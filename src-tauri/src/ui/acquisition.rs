//! IPC commands for the single-work pipeline (T 1.8) and the smart-bar
//! surface (T 1.9).
//!
//! Thin forwarding only (context map: Shell → acquisition is an open-host
//! service — commands do no business rules): [`start_single_work`] hands
//! the paste (and the optional explicit options) to the engine, which
//! samples the options snapshot at creation and spawns the pipeline;
//! the status queries read the engine's in-memory run table. T 1.9 adds
//! the J1 smart-bar trio:
//!
//! * [`preview_work`] — the engine's preview entry (解析 + 采集, no
//!   download): the preview card's data;
//! * [`preview_naming`] — the naming engine's read-only path preview
//!   (只读计算，不落盘 — `NamingEngine::work_dir` is pure) for the config
//!   drawer's naming preview;
//! * [`reveal_path`] — 打开文件夹: opens the system file manager on a
//!   work directory, resolved against the library root and verified to
//!   stay inside it (INV-LIB-02's inside-the-root rule, enforced at the
//!   boundary that receives a path from the renderer).
//!
//! T 3.5 adds the J7 following-selection pair: [`list_following_page`]
//! (the dialog's paged pull, the account's session inside) and
//! [`create_following_tasks`] (the expansion — one `author_posts` task
//! per checked author, no account binding).
//!
//! Progress never travels through a command: the app wiring spawns one
//! forwarder task at startup that relays the engine's broadcast channel
//! into `run_progress` Tauri events (FB-01 — the engine side already
//! merged byte progress to ≥100ms spacing; see `app::init_engine_state`).
//!
//! Errors are a serializable [`CommandError`]: the stable `code` (the
//! `errors.<code>` i18n key's suffix — the UI renders readable copy from
//! it) plus a log-side `message`. A failed download therefore never
//! leaves the frontend with nothing to show (不白屏).

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tauri::Manager;

use crate::core::acquisition::error::PipelineError;
use crate::core::acquisition::{
    DownloadOptions, FollowingAuthorSelection, FollowingPage, ListTaskStart, ListingProbe,
    PreviewCard, RunId, WorkEngine, WorkRunSnapshot,
};

/// The serializable command error: a stable i18n-mappable code plus the
/// log-side technical message.
#[derive(Debug, serde::Serialize)]
pub struct CommandError {
    /// The stable error code — the `errors.<code>` locale key's suffix.
    pub code: String,
    /// Log-side technical detail; user-facing copy comes from the code.
    pub message: String,
}

impl From<PipelineError> for CommandError {
    fn from(err: PipelineError) -> Self {
        Self {
            code: err.code().to_owned(),
            message: err.to_string(),
        }
    }
}

/// Starts one single-work download (J1): parses the pasted text, freezes
/// the options snapshot (the explicit one, or the global defaults
/// sampled at this creation moment), and spawns the pipeline. Returns
/// the run id the progress events and status queries address.
/// `display_name` (T 2.7, 挂账 1) seeds the task row's title — the J1
/// flow passes the preview card's work title; `null` leaves the row
/// unnamed (the fallback chain resolves it at read time).
///
/// Generic over the runtime so tests can direct-call the command with
/// the mock runtime while the app registers it with Wry.
#[tauri::command]
pub async fn start_single_work<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    url: String,
    options: Option<DownloadOptions>,
    display_name: Option<String>,
) -> Result<RunId, CommandError> {
    let engine = Arc::clone(app.state::<Arc<WorkEngine>>().inner());
    engine
        .start_single_work(&url, options, display_name)
        .await
        .map_err(CommandError::from)
}

/// One run's current state; `null` for an unknown (or evicted) id.
#[tauri::command]
pub fn get_work_status<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    run_id: RunId,
) -> Option<WorkRunSnapshot> {
    app.state::<Arc<WorkEngine>>().run_status(run_id)
}

/// Every retained run's state, ascending by run id — the in-progress
/// rows and the recent finished ones.
#[tauri::command]
pub fn list_work_runs<R: tauri::Runtime>(app: tauri::AppHandle<R>) -> Vec<WorkRunSnapshot> {
    app.state::<Arc<WorkEngine>>().run_statuses()
}

/// Previews one pasted link (J1 step 1): parse + collect the work's
/// metadata, nothing else — no run state, no disk. The error codes are
/// the pipeline's own (J1-E1 `unsupported_link`, J1-E2 `paid_content`,
/// the batch-scope `deferred_target`), so the preview card renders
/// failures from the same vocabulary the run rows use.
#[tauri::command]
pub async fn preview_work<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    url: String,
) -> Result<PreviewCard, CommandError> {
    let engine = Arc::clone(app.state::<Arc<WorkEngine>>().inner());
    engine
        .preview_single_work(&url)
        .await
        .map_err(CommandError::from)
}

// ---------------------------------------------------------------------------
// The J2 batch creation path (T 2.6: probe + create)
// ---------------------------------------------------------------------------

/// Probes one pasted link's listing surface (J2 steps 1–2): the mode
/// visibility the tabs grey against, plus the author profile the info
/// card renders (best-effort — `author: null` when the platform did
/// not answer one). The command is the J2 surface's own entry: the
/// renderer calls it after the J1 preview refused the link with the
/// batch-scope `deferred_target` code (the smart bar's dual-form
/// routing — 单作品链接→J1 预览卡, 作者/变体链接→J2 作者卡).
///
/// Nothing is persisted (probe 零落库); a `single_work` link is
/// refused with the same `deferred_target` code (the J1 preview is
/// that link's own surface).
#[tauri::command]
pub async fn probe_listing<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    url: String,
) -> Result<ListingProbe, CommandError> {
    let engine = Arc::clone(app.state::<Arc<WorkEngine>>().inner());
    engine.probe_modes(&url).await.map_err(CommandError::from)
}

/// Creates and starts one batch listing task (J2 step 4: 创建 Task +
/// 首个 Run 入队): the URL, the mode tab the user selected (the
/// stable `TargetKind` code — `author_posts` / `author_likes` /
/// `author_collections`; a variant link passes `author_posts`, the
/// parse's own posts semantics), and the options snapshot to freeze
/// (the listing filters 数量上限/时间范围 ride inside it; `None`
/// samples the global defaults at this creation moment, exactly like
/// `start_single_work`). `display_name` (T 2.7, 挂账 1) seeds the task
/// row's title — the J2 flow passes the probe's author nickname or the
/// variant page's title.
///
/// Answers the ids the completion toast and the task center address;
/// the run is already executing when this resolves (IA-01: the
/// renderer shows the toast and frees the page).
#[tauri::command]
pub async fn create_list_task<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    url: String,
    mode: String,
    options: Option<DownloadOptions>,
    display_name: Option<String>,
) -> Result<ListTaskStart, CommandError> {
    // T 4.6 (FR-SH-09): a listing target needs activation — see
    // `ui::activation` (FR-SH-09's gating matrix).
    crate::ui::activation::require_capability(
        &app,
        crate::ui::activation::ActivationCapability::Listing,
    )?;
    let kind =
        crate::platform::contract::TargetKind::from_code(&mode).ok_or_else(|| CommandError {
            code: "unsupported_link".to_owned(),
            message: format!("unknown listing mode code: {mode}"),
        })?;
    let engine = Arc::clone(app.state::<Arc<WorkEngine>>().inner());
    engine
        .start_list_task(&url, kind, options, display_name)
        .await
        .map_err(CommandError::from)
}

/// Creates and starts one **account-bound listing** task (T 3.4, J3
/// step 2 / FR-AC-07-A1): the account-card entry's creation moment.
/// `account_id` names the bound account; `kind` is the stable kind
/// code (`my_likes` / `my_collections`); `options` freezes like
/// `create_list_task`'s (`None` samples the defaults); `display_name`
/// seeds the task row's title (the J3 flow passes 我的点赞/我的收藏夹 ·
/// the account's label).
///
/// The J3 hard rule runs inside: a bound session that is not `active`
/// answers the `login_expired` code — the page renders the re-login
/// prompt (J3-E: 阻止创建), never a doomed task.
#[tauri::command]
pub async fn create_account_task<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    account_id: String,
    kind: String,
    options: Option<DownloadOptions>,
    display_name: Option<String>,
) -> Result<ListTaskStart, CommandError> {
    // T 4.6 (FR-SH-09): a listing target needs activation — see
    // `ui::activation` (FR-SH-09's gating matrix).
    crate::ui::activation::require_capability(
        &app,
        crate::ui::activation::ActivationCapability::Listing,
    )?;
    let kind =
        crate::platform::contract::TargetKind::from_code(&kind).ok_or_else(|| CommandError {
            code: "unsupported_link".to_owned(),
            message: format!("unknown account listing kind code: {kind}"),
        })?;
    let engine = Arc::clone(app.state::<Arc<WorkEngine>>().inner());
    engine
        .start_account_list_task(kind, &account_id, options, display_name)
        .await
        .map_err(CommandError::from)
}

// ---------------------------------------------------------------------------
// The J7 following-selection path (T 3.5: pull + expansion)
// ---------------------------------------------------------------------------

/// One checked author the expansion creates a task for (T 3.5, J7
/// step 4): the following card's own data echoed back — the author id,
/// the display name (the task row's seeded title), and the canonical
/// posts link the card carried.
#[derive(Debug, Clone, Deserialize)]
pub struct FollowingAuthorSelectionDto {
    /// The author's platform-side id (douyin: sec_uid).
    pub author_id: String,
    /// The author's display name — the task row's `display_name`.
    pub display_name: String,
    /// The canonical author-posts URL the following card carried.
    pub posts_url: String,
}

/// Pulls one page of the account's following listing (T 3.5, J7 step 1
/// / FR-DL-07): the selection dialog's paged read — 头像/昵称/简介 cards
/// plus the continuation cursor the next call passes back.
///
/// The session chain runs inside (`provide_session`, the J3 lane's
/// own): a bound session that is not `active` — or a platform
/// login-required answer — resolves with the `login_expired` code, the
/// J7-E banner's signal (the loaded pages stay client-side).
#[tauri::command]
pub async fn list_following_page<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    account_id: String,
    cursor: Option<String>,
) -> Result<FollowingPage, CommandError> {
    let engine = Arc::clone(app.state::<Arc<WorkEngine>>().inner());
    engine
        .list_following_page(&account_id, cursor)
        .await
        .map_err(CommandError::from)
}

/// Creates and starts one `author_posts` task per checked author (T
/// 3.5, J7 step 4 / FR-DL-07-A1: the following_selection expansion).
/// `authors` carries the dialog's checked set; the options freeze
/// (`None` samples the defaults once for the whole batch); every task
/// row's `display_name` is the author's name. The tasks are **public**
/// author listings — no account binding, no session involved (the
/// account was the discovery context only).
///
/// Answers the started tasks' ids — the toast's count and the task
/// center's rows (N checked → N tasks).
#[tauri::command]
pub async fn create_following_tasks<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    authors: Vec<FollowingAuthorSelectionDto>,
    options: Option<DownloadOptions>,
) -> Result<Vec<ListTaskStart>, CommandError> {
    // T 4.6 (FR-SH-09): a listing target needs activation — see
    // `ui::activation` (FR-SH-09's gating matrix).
    crate::ui::activation::require_capability(
        &app,
        crate::ui::activation::ActivationCapability::Listing,
    )?;
    let selections = authors
        .into_iter()
        .map(|author| FollowingAuthorSelection {
            author_id: crate::platform::contract::AuthorId::new(author.author_id),
            display_name: author.display_name,
            posts_url: author.posts_url,
        })
        .collect::<Vec<_>>();
    let engine = Arc::clone(app.state::<Arc<WorkEngine>>().inner());
    engine
        .start_following_author_tasks(&selections, options)
        .await
        .map_err(CommandError::from)
}

// ---------------------------------------------------------------------------
// The naming preview (J1 step 2b)
// ---------------------------------------------------------------------------

/// The metadata one naming preview renders from — the preview card's
/// own fields (the drawer passes what the card collected) or `None`
/// for the built-in sample (a work with no context yet).
#[derive(Debug, Clone, Deserialize)]
pub struct NamingSample {
    /// The platform layer's directory spelling.
    pub platform: String,
    /// The work's platform-side id.
    pub work_id: String,
    /// The work's title.
    pub title: Option<String>,
    /// The author's display name.
    pub author_nickname: String,
    /// The author's platform-side id.
    pub author_id: String,
    /// Unix-epoch seconds of publication.
    pub published_at: Option<i64>,
    /// The listing mode layer (T 2.6): the J2 drawer's naming preview
    /// passes the selected mode tab (作品/点赞/收藏夹 — the path's
    /// mode layer) or its spelled code; the J1 drawer omits it (the
    /// post layer, the single-work default). Any unknown spelling
    /// falls back to the post layer.
    #[serde(default)]
    pub mode: Option<String>,
}

impl NamingSample {
    /// The built-in sample (no preview context): a representative work
    /// whose rendered path shows every template variable's shape.
    fn builtin() -> Self {
        Self {
            platform: "douyin".to_owned(),
            work_id: "7123456789012345678".to_owned(),
            title: Some("作品标题示例".to_owned()),
            author_nickname: "作者示例".to_owned(),
            author_id: "MS4wLjABAAAAexample".to_owned(),
            published_at: Some(1_733_241_600),
            mode: None,
        }
    }
}

/// The naming preview's answer: the work directory's placement — the
/// path preview (只读计算，不落盘) plus the work-layer base name the
/// file-name preview builds its `{base}.mp4` / `{base}_cover.jpg` list
/// from client-side.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NamingPreview {
    /// The work directory's path below the library root (`/`-separated).
    pub relative_path: String,
    /// The work directory's absolute path.
    pub full_path: String,
    /// The work layer's directory name (the file names' base).
    pub work_base: String,
}

/// Computes one naming preview: the real engine, the real template
/// validation (an invalid template answers `invalid_naming_template`
/// with every illegal variable named), no disk writes. Pure
/// computation on the caller's thread — `NamingEngine::work_dir`
/// touches nothing.
#[tauri::command]
pub fn preview_naming<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    template: String,
    sample: Option<NamingSample>,
) -> Result<NamingPreview, CommandError> {
    let engine = Arc::clone(app.state::<Arc<WorkEngine>>().inner());
    let sample = sample.unwrap_or_else(NamingSample::builtin);
    // The NameInput mapping mirrors the pipeline's own (pipeline.rs):
    // today as the fallback date, the video kind's `{type}` spelling —
    // a preview is a read-only rehearsal of the real input. The mode
    // layer: the sample's own (the J2 drawer's selected tab) with the
    // post layer as the default — the J1 single-work spelling.
    let mode = sample
        .mode
        .as_deref()
        .and_then(crate::storage::naming::ListMode::from_code)
        .unwrap_or(crate::storage::naming::ListMode::Post);
    let input = crate::storage::naming::NameInput {
        platform: sample.platform,
        work_id: sample.work_id,
        title: sample.title,
        author_nickname: sample.author_nickname,
        author_id: sample.author_id,
        published_at: sample.published_at,
        fallback_date: Some(chrono::Local::now().date_naive()),
        work_kind: crate::storage::naming::WorkKind::Video,
        mode,
    };
    let naming = crate::storage::naming::NamingEngine::new(crate::storage::naming::NamingConfig {
        library_root: engine.library_root().to_path_buf(),
        template,
        author_style: crate::storage::naming::AuthorDirStyle::default(),
        group_by_mode: true,
    })
    .map_err(PipelineError::from)?;
    let work_dir = naming.work_dir(&input).map_err(PipelineError::from)?;
    Ok(NamingPreview {
        relative_path: work_dir.relative_path.to_string_lossy().replace('\\', "/"),
        full_path: work_dir.full_path.to_string_lossy().replace('\\', "/"),
        work_base: work_dir.work,
    })
}

// ---------------------------------------------------------------------------
// 打开文件夹 (J1 step 3)
// ---------------------------------------------------------------------------

/// Opens the system file manager on one work directory (the completion
/// toast's 打开文件夹 button). The renderer sends the work directory
/// root-relative; the command resolves it against the library root and
/// refuses anything resolving outside it (INV-LIB-02's boundary check —
/// the renderer is untrusted input for paths).
#[tauri::command]
pub fn reveal_path<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    relative_dir: String,
) -> Result<(), CommandError> {
    let engine = Arc::clone(app.state::<Arc<WorkEngine>>().inner());
    let root = engine.library_root();
    let root = root.canonicalize().map_err(|source| {
        CommandError::disk(format!(
            "canonicalizing the library root {} failed: {source}",
            root.display()
        ))
    })?;
    let joined = root.join(relative_dir.trim_start_matches(['/', '\\']));
    let target = joined.canonicalize().map_err(|source| {
        CommandError::disk(format!(
            "canonicalizing {} failed: {source}",
            joined.display()
        ))
    })?;
    // Inside-the-root check on canonicalized paths: no `..` traversal
    // and no absolute-path smuggling from the renderer.
    if !target.starts_with(&root) {
        return Err(CommandError::disk(format!(
            "the path {} resolves outside the library root",
            target.display()
        )));
    }
    reveal_in_file_manager(&target).map_err(|source| {
        CommandError::disk(format!(
            "opening the file manager on {} failed: {source}",
            target.display()
        ))
    })
}

impl CommandError {
    /// A `disk_error`-coded command error with a log-side message.
    fn disk(message: String) -> Self {
        Self {
            code: "disk_error".to_owned(),
            message,
        }
    }
}

/// A debug-only command that triggers the preview flow for a given URL
/// by navigating the main window to `?preview=<url>` — the React app
/// reads the query param on mount and calls `startPreview`
/// deterministically (keyboard simulation is unreliable for WebView2's
/// Chromium canvas; URL navigation is the deterministic path).
///
/// Never registered in release builds (`#[cfg(debug_assertions)]`).
#[cfg(debug_assertions)]
#[tauri::command]
pub fn dev_inject_smart_bar_url<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    url: String,
) -> Result<(), CommandError> {
    use tauri::Manager;
    let Some(window) = app.get_webview_window(crate::app::single_instance::MAIN_WINDOW_LABEL)
    else {
        return Err(CommandError {
            code: "disk_error".to_owned(),
            message: "the main window is not open".to_owned(),
        });
    };
    // Navigate to the same page with ?preview=<url> — the React app's
    // mount effect reads this and triggers startPreview.
    let current = window.url().map_err(|error| CommandError {
        code: "disk_error".to_owned(),
        message: format!("reading the window URL failed: {error}"),
    })?;
    let mut target = current;
    target
        .query_pairs_mut()
        .clear()
        .append_pair("preview", &url);
    window
        .eval(format!(
            "window.location.href = '{}';",
            target.as_str().replace('\'', "\\'")
        ))
        .map_err(|error| CommandError {
            code: "disk_error".to_owned(),
            message: format!("eval failed: {error}"),
        })
}

/// Opens the OS file manager on `path` — selecting it when it is a
/// file, opening it when it is a directory.
///
/// Deliberately hand-rolled (the `opener`-crate equivalent was weighed
/// and declined: the command surface is one platform call each, and a
/// dependency for three `std::process::Command` lines buys nothing).
/// The command selection is pure and unit-tested; the spawn itself is
/// verified by the live dev run (spawning explorer in a unit test would
/// open windows on the dev machine).
fn reveal_in_file_manager(path: &std::path::Path) -> std::io::Result<()> {
    #[cfg(target_os = "windows")]
    {
        // `explorer /select,<path>` reveals a file in its parent; a
        // bare `explorer <dir>` opens the directory.
        let mut command = std::process::Command::new("explorer");
        if path.is_file() {
            command.arg(format!("/select,{}", path.display()));
        } else {
            command.arg(path);
        }
        // explorer returns 1 on success more often than not — its exit
        // status is not a health signal, so it is ignored.
        command.spawn()?;
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        // `open -R` reveals in Finder; `open` opens the directory.
        let mut command = std::process::Command::new("open");
        if path.is_file() {
            command.arg("-R").arg(path);
        } else {
            command.arg(path);
        }
        command.spawn()?;
        Ok(())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open").arg(path).spawn()?;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// The bridge canary (T U.19's mock-lane H1 dev walk + T U.19b's live PoC;
// debug builds only)
// ---------------------------------------------------------------------------

/// The bridge canary's managed state: the injected page-bridge client the
/// dev lane built, kept for the canary command below, and the lane's
/// answer to one question — whether an answer body may leave the process.
/// The default (every other lane, the T U.20 production lane included)
/// carries no client — the canary command refuses there.
///
/// The two lanes that inject a client differ on the body:
///
/// * the **mock lane** (`LUMICATCH_MOCK_BRIDGE=1`) replays the committed
///   **fixture** body — test data, so the walk's evidence may quote its
///   head (`raw_body: true`);
/// * the **live PoC lane** (`LUMICATCH_LIVE_BRIDGE=1`, T U.19b) answers
///   with **platform traffic** — its body never leaves the process
///   (`raw_body: false`); the record is the redacted digest
///   ([`bridge_poc`](crate::account::bridge_poc)).
#[cfg(debug_assertions)]
pub struct DevBridgeCanary {
    /// The lane's injected client (see `app::init_engine_state`). The
    /// concrete client type: the live PoC's warm-up
    /// ([`BridgeWindowClient::open_and_settle`]) is not a port method.
    pub bridge: Option<Arc<crate::account::bridge_window::BridgeWindowClient>>,
    /// Whether the lane's answer is test data the record may quote.
    pub raw_body: bool,
}

/// The canary's outcome record — the fields the evidence pins (the
/// delivered answer's status; the body's head on test-data lanes only;
/// T U.19b's redacted digest and its verdict).
#[cfg(debug_assertions)]
#[derive(Serialize)]
pub struct DevBridgeCanaryAnswer {
    /// The lane's outcome line: `delivered` or the bridge error's own
    /// text (the degrade/terminal states name themselves).
    pub outcome: String,
    /// The delivered answer's HTTP status.
    pub status: Option<u16>,
    /// The delivered body's head (test-data lanes only — enough to pin
    /// which fixture body the mock page replayed; `None` on the live
    /// PoC lane, whose answers are platform traffic).
    pub body_head: Option<String>,
    /// The delivered answer's redacted digest (T U.19b): shape facts
    /// only, never body text.
    pub digest: Option<crate::account::bridge_poc::CanaryDigest>,
    /// What the digest says about the Argus gate (T U.19b).
    pub verdict: Option<crate::account::bridge_poc::PocVerdict>,
}

#[cfg(debug_assertions)]
impl DevBridgeCanaryAnswer {
    /// A refused canary — the bridge error names the outcome.
    fn refused(outcome: impl Into<String>) -> Self {
        Self {
            outcome: outcome.into(),
            status: None,
            body_head: None,
            digest: None,
            verdict: None,
        }
    }
}

/// The canary's requested work (the `detail_request` shape the port's
/// suites drive).
#[cfg(debug_assertions)]
const CANARY_AWEME_ID: &str = "7350549646003625473";

/// (debug builds only) One whitelisted GATED canary through the
/// **injected** page-bridge client — straight into the port's `fetch`
/// (never through the adapter's routing seam, so no routing verdict —
/// D3's anonymous row included — stands between this command and the
/// hidden window):
///
/// * the **mock lane** (`LUMICATCH_MOCK_BRIDGE=1`) — T U.19's H1
///   end-to-end walk: the protocol validations, the lazy open, the eval
///   dispatch, the `takeDone` polls, the settled answer landing in
///   Rust, all against the mock bridge page;
/// * the **live PoC lane** (`LUMICATCH_LIVE_BRIDGE=1`) — T U.19b's U-B1
///   gate: the same walk against the **real** douyin page, the answer
///   recorded as a redacted digest.
///
/// `settle_ms` (T U.19b): open the hidden window and hold this long
/// before the measured fetch, so the page's own SDK has loaded (the
/// hook's readiness is true as soon as the document exists — see
/// [`BridgeWindowClient::open_and_settle`]). Omitted: the fetch opens
/// the window itself and dispatches at readiness.
#[cfg(debug_assertions)]
#[tauri::command]
pub async fn dev_bridge_canary<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    settle_ms: Option<u64>,
) -> Result<DevBridgeCanaryAnswer, CommandError> {
    use crate::account::bridge_poc::{digest_answer, poc_verdict};
    use crate::platform::douyin::bridge::{BridgeMethod, BridgeRequest, PageBridge};
    let Some((bridge, raw_body)) = app
        .try_state::<DevBridgeCanary>()
        .and_then(|state| state.bridge.clone().map(|bridge| (bridge, state.raw_body)))
    else {
        return Err(CommandError {
            code: "not_available".to_owned(),
            message: "the bridge lane is not injected \
                      (LUMICATCH_MOCK_BRIDGE=1 or LUMICATCH_LIVE_BRIDGE=1 wires it)"
                .to_owned(),
        });
    };
    if let Some(settle_ms) = settle_ms {
        if let Err(error) = bridge
            .open_and_settle(std::time::Duration::from_millis(settle_ms))
            .await
        {
            tracing::info!(
                outcome = %error,
                "the bridge canary was refused before dispatch (the warm-up)"
            );
            return Ok(DevBridgeCanaryAnswer::refused(format!("{error}")));
        }
    }
    // The 14th whitelist path, the detail canary's own shape — the same
    // request face the port's suites drive; the mock page replays the
    // committed detail fixture body for it (the port validates it again
    // itself: P4/P8 at the boundary).
    let request = BridgeRequest::new(
        "/aweme/v1/web/aweme/detail/",
        BridgeMethod::Get,
        &[("aweme_id", CANARY_AWEME_ID), ("aid", "6383")],
        &[],
    );
    let answer = match bridge.fetch(request).await {
        Ok(answer) => answer,
        Err(error) => {
            tracing::info!(outcome = %error, "the bridge canary was refused");
            return Ok(DevBridgeCanaryAnswer::refused(format!("{error}")));
        }
    };
    let digest = digest_answer(&answer, CANARY_AWEME_ID);
    let verdict = poc_verdict(&digest);
    // The record is the digest — never the body: on the live PoC lane
    // the body is platform traffic (AGENTS.md's log red line).
    tracing::info!(
        outcome = "delivered",
        http_status = digest.http_status,
        body_len = digest.body_len,
        body_kind = ?digest.body_kind,
        status_code = ?digest.status_code,
        status_msg = ?digest.status_msg,
        login_required = digest.login_required,
        verdict = ?verdict,
        gate_passed = ?verdict.gate_passed(),
        "the bridge canary answered (redacted digest)"
    );
    Ok(DevBridgeCanaryAnswer {
        outcome: "delivered".to_owned(),
        status: Some(answer.status),
        body_head: raw_body.then(|| answer.body.chars().take(160).collect()),
        digest: Some(digest),
        verdict: Some(verdict),
    })
}
