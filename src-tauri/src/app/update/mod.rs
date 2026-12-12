//! The update lane (T 4.5 / FR-SH-06) — the Shell context's own module
//! over `tauri-plugin-updater`.
//!
//! One build belongs to one update channel, decided by the same
//! build-time variable as the activation scope
//! (`LUMICATCH_RELEASE_CHANNEL`, spec refinement A1) — see
//! [`channel`] for the table. A `preview` build has no channel and its
//! update commands refuse without a request; a `beta` / `stable`
//! build updates over its channel's endpoint, verifying every package
//! against the channel's own public key (`LUMICATCH_UPDATER_PUBLIC_KEY`
//! at build time — missing key means no update lane, the safe default:
//! an update check that cannot verify a signature must not fetch one).
//!
//! What this module owns:
//!
//! * [`plugin`] — the updater plugin registered for its Rust-side API
//!   only ([`UpdaterExt`], driven by the commands in `ui::update`); the
//!   frontend never calls the plugin's own commands, so no capability
//!   grants them;
//! * [`UpdateLane`] — endpoint + public key, resolved per call: release
//!   builds read the build-time values, debug builds honor the dev
//!   lane's two environment variables (the `LUMICATCH_PROBE_URL`
//!   precedent — both set or neither, loopback so a machine proxy never
//!   sits in between);
//! * [`check`] / [`download_update`] / [`install_pending`] — the three
//!   steps of the update flow. A failed verification is a refusal, not
//!   a downgrade: [`UpdateError::BadSignature`] propagates and nothing
//!   is installed.
//!
//! What this module does not decide:
//!
//! * The real endpoint URLs and the production key pairs — release
//!   configuration, T 4.10's gate (see `docs/explanation/release-process.md`
//!   for the custody and rotation procedure this task writes there).
//! * When the install happens — the caller (`ui::update`) owns the
//!   jobs-active confirmation gate.

pub mod channel;

use std::sync::Mutex;
use std::time::Duration;

use tauri::{Manager, Runtime};
use tauri_plugin_updater::{Update, UpdaterExt};
use url::Url;

#[cfg(not(debug_assertions))]
use crate::app::activation::build_scope;

pub use channel::{channel_for, endpoint_for, is_loopback, UpdateChannel};

/// How long a manifest check may take before the lane gives up — an
/// unreachable update source must never pin anything (FR-SH-06-H2).
const CHECK_TIMEOUT: Duration = Duration::from_secs(30);

/// How long a package download may take.
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(300);

/// The build-time variable carrying this channel's updater public key
/// (the minisign public key, base64 of the two-line `.pub` file — the
/// same format the Tauri CLI's `signer generate` produces).
pub const UPDATER_PUBLIC_KEY_ENV: &str = "LUMICATCH_UPDATER_PUBLIC_KEY";

/// The updater plugin, registered for its Rust-side API only.
///
/// Deliberately bare: the endpoints and the public key are lane
/// decisions, applied per check through [`UpdaterBuilder`] — one code
/// path for the release channels and the dev lane alike.
pub fn plugin<R: Runtime>() -> tauri::plugin::TauriPlugin<R, tauri_plugin_updater::Config> {
    tauri_plugin_updater::Builder::new().build()
}

/// One update lane: the manifest endpoint and the public key every
/// package from it is verified against.
#[derive(Debug, Clone)]
pub struct UpdateLane {
    /// The channel's `latest.json` endpoint.
    pub endpoint: Url,
    /// The channel's minisign public key (the config-format string:
    /// base64 of the two-line public key file).
    pub pubkey: String,
}

impl UpdateLane {
    /// Parses a lane; `None` (with a warning) for a malformed endpoint,
    /// so a bad build-time injection degrades to "no update lane"
    /// instead of a startup failure.
    pub fn new(endpoint_text: &str, pubkey: &str) -> Option<Self> {
        let endpoint = Url::parse(endpoint_text).map_err(|error| {
            tracing::warn!(
                endpoint = endpoint_text,
                error = %error,
                "the update endpoint does not parse; the update lane is disabled"
            );
        });
        let endpoint = endpoint.ok()?;
        if pubkey.trim().is_empty() {
            tracing::warn!("the update public key is empty; the update lane is disabled");
            return None;
        }
        Some(Self {
            endpoint,
            pubkey: pubkey.trim().to_owned(),
        })
    }
}

/// The lane this build updates over, or `None` when it has none.
///
/// * A **debug build** (always preview scope) honors the dev lane's two
///   runtime variables — `LUMICATCH_DEV_UPDATE_ENDPOINT` and
///   `LUMICATCH_DEV_UPDATE_PUBKEY` (both set or neither: half a lane
///   must never fetch). The build-time variables are ignored, so test
///   results never depend on the machine that compiled them (the A1
///   rule the activation build config applies).
/// * A **release build** resolves its channel from the build scope and
///   reads the build-time endpoint and public key. A missing public key
///   means no lane — the safe default: a check that cannot verify a
///   signature must not download one.
///
/// The split between the two is decided at compile time (`#[cfg]`),
/// never by a runtime `cfg!` branch: `dev_lane` is a debug-only
/// symbol, so a release build must not name it at all — a runtime
/// branch still resolves the call and breaks the release build
/// (E0425).
pub fn resolve_lane() -> Option<UpdateLane> {
    #[cfg(debug_assertions)]
    let lane = dev_lane();
    #[cfg(not(debug_assertions))]
    let lane = release_lane();
    lane
}

/// The release lane: the build's channel from the build scope, the
/// build-time endpoint, and the channel's public key. Release-only —
/// the mirror of `dev_lane`'s gate, so neither profile compiles the
/// other's symbol (dead code in the one, E0425 in the other).
#[cfg(not(debug_assertions))]
fn release_lane() -> Option<UpdateLane> {
    let channel = channel_for(build_scope())?;
    let endpoint = endpoint_for(
        channel,
        option_env!("LUMICATCH_UPDATE_BETA_ENDPOINT"),
        option_env!("LUMICATCH_UPDATE_STABLE_ENDPOINT"),
    );
    let pubkey = option_env!("LUMICATCH_UPDATER_PUBLIC_KEY")?;
    UpdateLane::new(&endpoint, pubkey)
}

#[cfg(debug_assertions)]
fn dev_lane() -> Option<UpdateLane> {
    let endpoint = std::env::var("LUMICATCH_DEV_UPDATE_ENDPOINT").ok()?;
    let pubkey = std::env::var("LUMICATCH_DEV_UPDATE_PUBKEY").ok()?;
    UpdateLane::new(&endpoint, &pubkey)
}

/// One available update, as the UI reads it.
#[derive(Debug, Clone, serde::Serialize, PartialEq, Eq)]
pub struct UpdateInfo {
    /// The version the channel announces.
    pub version: String,
    /// The release notes (更新日志) the channel announces.
    pub notes: Option<String>,
    /// The RFC 3339 publish date, when the manifest carried one.
    pub pub_date: Option<String>,
}

/// A downloaded-and-verified update, ready to install. `Debug` is the
/// version string — the plugin's update object itself is not `Debug`.
#[derive(Clone)]
pub struct PendingUpdate {
    /// The plugin's update object — carries the install context.
    pub update: Update,
    /// The verified package bytes.
    pub bytes: Vec<u8>,
}

impl std::fmt::Debug for PendingUpdate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PendingUpdate")
            .field("version", &self.update.version)
            .field("bytes", &self.bytes.len())
            .finish()
    }
}

/// The pending update, held between the silent download and the
/// user-confirmed install. Managed lazily by the commands; first
/// writer wins, a later download replaces the earlier one wholesale.
#[derive(Default)]
pub struct PendingUpdateCell(Mutex<Option<PendingUpdate>>);

impl PendingUpdateCell {
    /// The pending update, if one was downloaded.
    pub fn pending(&self) -> Option<PendingUpdate> {
        self.0
            .lock()
            .expect("the pending-update lock is never poisoned on release")
            .clone()
    }

    /// Replaces the pending update.
    pub fn replace(&self, pending: Option<PendingUpdate>) {
        *self
            .0
            .lock()
            .expect("the pending-update lock is never poisoned on release") = pending;
    }
}

/// Why an update step refused. The codes are stable identifiers — the
/// `errors.<code>` i18n keys render the user-facing copy.
#[derive(Debug, thiserror::Error)]
pub enum UpdateError {
    /// This build has no update channel (a preview build, or a release
    /// without a public key) — the step never reached the network.
    #[error("this build has no update channel")]
    NoChannel,
    /// The manifest check failed: unreachable source, a bad manifest, a
    /// missing platform entry (FR-SH-06-H2: the app is unaffected).
    #[error("the update check failed: {0}")]
    CheckFailed(String),
    /// The package's signature did not verify against the channel key —
    /// refused, nothing installed (校验失败报错不降级).
    #[error("the update package signature did not verify")]
    BadSignature,
    /// The package download failed below the signature step.
    #[error("the update download failed: {0}")]
    DownloadFailed(String),
}

impl UpdateError {
    /// The stable error code — the `errors.<code>` locale key's suffix.
    pub fn code(&self) -> &'static str {
        match self {
            Self::NoChannel => "update_no_channel",
            Self::CheckFailed(_) => "update_check_failed",
            Self::BadSignature => "update_bad_signature",
            Self::DownloadFailed(_) => "update_download_failed",
        }
    }
}

/// The updater as the lane configures it: the channel's endpoint and
/// key, no proxy for loopback, a bounded timeout.
///
/// The builder comes from [`UpdaterExt::updater_builder`], which
/// already registers `on_before_exit(app.cleanup_before_exit)` — the
/// tray icons clear, the windows hide, and the resource tables drain
/// on the Windows installer's hard-exit path (`install_inner` runs
/// the hooks, then `std::process::exit(0)`), so no hook needs to be
/// added here.
fn lane_updater<R: Runtime>(
    app: &tauri::AppHandle<R>,
    lane: &UpdateLane,
    timeout: Duration,
) -> Result<tauri_plugin_updater::Updater, UpdateError> {
    let mut builder = app
        .updater_builder()
        .endpoints(vec![lane.endpoint.clone()])
        .map_err(|error| UpdateError::CheckFailed(error.to_string()))?
        .pubkey(lane.pubkey.clone())
        .timeout(timeout);
    if is_loopback(&lane.endpoint) {
        // The loopback rule (`tests/common`): a machine proxy must never
        // sit between the app and its own loopback — the dev lane's mock
        // server is exactly that.
        builder = builder.no_proxy();
    }
    builder
        .build()
        .map_err(|error| UpdateError::CheckFailed(error.to_string()))
}

/// Checks the lane for an update (FR-SH-06-A1): `None` when the channel
/// is up to date (or answered `204`), the version and notes otherwise.
pub async fn check<R: Runtime>(
    app: &tauri::AppHandle<R>,
    lane: &UpdateLane,
) -> Result<Option<UpdateInfo>, UpdateError> {
    let updater = lane_updater(app, lane, CHECK_TIMEOUT)?;
    let update = updater
        .check()
        .await
        .map_err(|error| UpdateError::CheckFailed(error.to_string()))?;
    Ok(update.map(|update| UpdateInfo {
        version: update.version.clone(),
        notes: update.body.clone(),
        pub_date: update.date.map(|date| date.to_string()),
    }))
}

/// Checks, downloads, and verifies the update package — the silent
/// background download of FR-SH-06. Verification failure is a refusal
/// ([`UpdateError::BadSignature`]); a verified package is returned for
/// the caller to hold and install on its own gates.
pub async fn download_update<R: Runtime>(
    app: &tauri::AppHandle<R>,
    lane: &UpdateLane,
) -> Result<PendingUpdate, UpdateError> {
    let updater = lane_updater(app, lane, CHECK_TIMEOUT)?;
    let update = updater
        .check()
        .await
        .map_err(|error| UpdateError::CheckFailed(error.to_string()))?
        .ok_or(UpdateError::CheckFailed(
            "the channel no longer offers an update".to_owned(),
        ))?;
    let mut update = update;
    update.timeout = Some(DOWNLOAD_TIMEOUT);
    let bytes = update
        .download(|_chunk, _total| {}, || {})
        .await
        .map_err(|error| match error {
            tauri_plugin_updater::Error::Minisign(_) => UpdateError::BadSignature,
            other => UpdateError::DownloadFailed(other.to_string()),
        })?;
    Ok(PendingUpdate { update, bytes })
}

/// Installs a verified package. On Windows this launches the installer
/// and exits the app — the caller gates it (jobs-active
/// confirmation, debug-build refusal) before calling.
pub fn install_pending(pending: &PendingUpdate) -> Result<(), UpdateError> {
    pending
        .update
        .install(pending.bytes.clone())
        .map_err(|error| UpdateError::DownloadFailed(error.to_string()))
}

/// The pending-update cell, managing it on first use (first writer
/// wins; `manage` is a no-op when the state already exists).
pub fn ensure_pending_cell<R: Runtime>(
    app: &tauri::AppHandle<R>,
) -> tauri::State<'_, PendingUpdateCell> {
    if app.try_state::<PendingUpdateCell>().is_none() {
        app.manage(PendingUpdateCell::default());
    }
    app.state::<PendingUpdateCell>()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A lane needs both halves; a malformed endpoint or an empty key
    /// degrades to no lane rather than a broken one.
    #[test]
    fn a_lane_needs_a_well_formed_endpoint_and_key() {
        let lane = UpdateLane::new("http://localhost:5182/beta/latest.json", "  key  ")
            .expect("the lane parses");
        assert_eq!(
            lane.endpoint.as_str(),
            "http://localhost:5182/beta/latest.json"
        );
        assert_eq!(lane.pubkey, "key");
        for bad in [
            ("not a url", "key"),
            ("://no-scheme", "key"),
            ("http://localhost:5182/x", "  "),
            ("http://localhost:5182/x", ""),
        ] {
            assert!(UpdateLane::new(bad.0, bad.1).is_none(), "{bad:?}");
        }
    }
}
