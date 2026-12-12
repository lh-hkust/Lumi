//! IPC-level tests for the activation commands and the gate's matrix
//! (T 4.6 / FR-SH-09, the rework's gating matrix + ACT-04).
//!
//! The `#[tauri::command]` wrappers are exercised by direct call against
//! tauri's mock runtime (no WebView), the same way the other `ipc_*`
//! suites do. The mock app manages a real `ActivationService` over a
//! temporary data directory with test-only issuer keys and a fixed
//! device, so every path below is offline and repeatable.
//!
//! The three halves of the gate's contract are pinned here:
//!
//! * the matrix — collecting a single-work link (with the retry of a
//!   single-work task's failed item) is the standard edition and never
//!   meets the gate; the listing creators, the following expansion, and
//!   the scheduled triggers answer the refusal that matches the state
//!   (never activated, expired, an unreadable device identifier);
//! * the scheduler's lifecycle follows the activation (ACT-04): it
//!   starts on the activation command, never twice, and the expiry
//!   monitor stops it and clears the cooldown overrides it published;
//! * the downloaded library stays readable while unactivated — and
//!   after a refused activation (the phase package's "激活失败不影响已
//!   下载库的本地可用性").

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use lumicatch_lib::app::activation::code::{ActivationScope, TrustAnchors};
use lumicatch_lib::app::activation::fingerprint::Fingerprint;
use lumicatch_lib::app::activation::issuing::Issuer;
use lumicatch_lib::app::activation::state::{
    ActivationService, ActivationState, ACTIVATION_FILE_NAME,
};
use lumicatch_lib::app::scheduler_lifecycle::{
    ensure_started_with, recheck_activation, scheduler_running, shrink_monitor_running,
};
use lumicatch_lib::core::acquisition::task::TaskModelStore;
use lumicatch_lib::core::acquisition::{OptionsSource, WorkEngine};
use lumicatch_lib::platform::AdapterRegistry;
use lumicatch_lib::storage::database::{Database, DbError};
use lumicatch_lib::storage::download::{DownloaderConfig, StreamingDownloader};
use lumicatch_lib::storage::library::{LibraryQuery, LibraryStore, RegisterFile, RegisterInput};
use lumicatch_lib::storage::naming::{ListMode, WorkKind};
use lumicatch_lib::ui::acquisition::{
    create_account_task, create_following_tasks, create_list_task, start_single_work, CommandError,
    FollowingAuthorSelectionDto,
};
use lumicatch_lib::ui::activation::{
    activate_with_code, get_activation_status, require_capability, ActivationCapability,
};
use lumicatch_lib::ui::library::query_library;
use lumicatch_lib::ui::schedules::{create_scheduled_task, set_schedule_enabled};
use lumicatch_lib::ui::tasks::retry_task_item;
use tauri::Manager;

/// A key pair that exists only in this file — the stand-in for the
/// production issuer.
const PRODUCTION_SEED: [u8; 32] = [
    0x7c, 0x7c, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e,
    0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x1b, 0x1c, 0x1d, 0x1e, 0x1f, 0x20,
];

/// A second key pair that exists only in this file — the stand-in for
/// the development issuer.
const DEVELOPMENT_SEED: [u8; 32] = [
    0xa1, 0xa1, 0xa1, 0xa1, 0xa2, 0xa2, 0xa2, 0xa2, 0xa3, 0xa3, 0xa3, 0xa3, 0xa4, 0xa4, 0xa4, 0xa4,
    0xb1, 0xb1, 0xb1, 0xb1, 0xb2, 0xb2, 0xb2, 0xb2, 0xb3, 0xb3, 0xb3, 0xb3, 0xb4, 0xb4, 0xb4, 0xb4,
];

const THIS_DEVICE: Fingerprint = [0x6b; 16];
const OTHER_DEVICE: Fingerprint = [0xb6; 16];
const NOW: u64 = 1_700_000_000;

fn production() -> Issuer {
    Issuer::from_seed(&PRODUCTION_SEED).expect("the production seed is a valid Ed25519 seed")
}

fn development() -> Issuer {
    Issuer::from_seed(&DEVELOPMENT_SEED).expect("the development seed is a valid Ed25519 seed")
}

/// Both trusted test keys — what a pre-release or beta build carries.
fn both_keys() -> TrustAnchors {
    TrustAnchors {
        release: Some(production().public_key()),
        development: development().public_key(),
    }
}

/// A clock the test sets by hand (ACT-04's test seam).
struct ManualClock(Arc<AtomicU64>);

impl ManualClock {
    fn new(now: u64) -> Self {
        Self(Arc::new(AtomicU64::new(now)))
    }

    fn set(&self, now: u64) {
        self.0.store(now, Ordering::Relaxed);
    }

    fn source(&self) -> Arc<dyn Fn() -> u64 + Send + Sync> {
        let value = Arc::clone(&self.0);
        Arc::new(move || value.load(Ordering::Relaxed))
    }
}

/// A unique temporary directory, removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn path(&self) -> &std::path::Path {
        &self.0
    }

    fn new(label: &str) -> Self {
        static SERIAL: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "lumicatch-ipc-activation-{label}-{}-{}",
            std::process::id(),
            SERIAL.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("the temporary directory is created");
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The service the mock app manages: both test keys trusted, this fixed
/// device, its record under `dir`, judged by the manual clock on a
/// pre-release build.
async fn activation_service(dir: &TempDir, clock: &ManualClock) -> Arc<ActivationService> {
    trusted_service(dir, clock, ActivationScope::Preview, Ok(THIS_DEVICE)).await
}

/// A loaded service over `dir` trusting both test keys, on the given
/// build scope, for the given device.
async fn trusted_service(
    dir: &TempDir,
    clock: &ManualClock,
    build: ActivationScope,
    device: Result<Fingerprint, lumicatch_lib::app::activation::fingerprint::FingerprintError>,
) -> Arc<ActivationService> {
    Arc::new(
        ActivationService::new(dir.path(), both_keys(), build, device)
            .with_clock(clock.source())
            .load()
            .await,
    )
}

// ---------------------------------------------------------------------------
// FR-SH-09-A1: the status and activation commands
// ---------------------------------------------------------------------------

#[test]
fn ipc_a_valid_code_activates_and_the_status_persists() {
    let dir = TempDir::new("activate");
    let clock = ManualClock::new(NOW);
    let app = tauri::test::mock_app();
    let service = tauri::async_runtime::block_on(activation_service(&dir, &clock));
    app.manage(service);
    let handle = app.handle().clone();

    let before = get_activation_status(handle.clone()).expect("the service is managed");
    assert_eq!(before.state, ActivationState::Unactivated);
    assert_eq!(before.build_scope, ActivationScope::Preview);
    assert_eq!(before.code_scope, None);
    assert!(
        before.device_code.is_some(),
        "the user needs the device code to get a code issued"
    );

    let status = tauri::async_runtime::block_on(activate_with_code(
        handle.clone(),
        production().issue(&THIS_DEVICE, ActivationScope::Stable, None),
    ))
    .expect("a valid code activates");
    assert_eq!(status.state, ActivationState::Activated);
    assert_eq!(status.code_scope, Some(ActivationScope::Stable));

    let after = get_activation_status(handle.clone()).expect("the service is managed");
    assert_eq!(after.state, ActivationState::Activated);
    assert_eq!(after.activated_at, status.activated_at);
    assert!(
        dir.0.join(ACTIVATION_FILE_NAME).exists(),
        "the record is persisted"
    );
}

#[test]
fn ipc_every_refusal_carries_its_own_stable_code() {
    let dir = TempDir::new("refusals");
    let clock = ManualClock::new(NOW);
    let app = tauri::test::mock_app();
    let service = tauri::async_runtime::block_on(activation_service(&dir, &clock));
    app.manage(service);
    let handle = app.handle().clone();

    let table: [(&str, String, &str, Option<ActivationScope>); 5] = [
        (
            "an empty code",
            String::new(),
            "activation_invalid_code",
            None,
        ),
        (
            "arbitrary text",
            "hello".to_owned(),
            "activation_invalid_code",
            None,
        ),
        (
            "a code issued by an untrusted issuer",
            Issuer::from_seed(&[0x33; 32]).expect("a valid seed").issue(
                &THIS_DEVICE,
                ActivationScope::Beta,
                None,
            ),
            "activation_bad_signature",
            None,
        ),
        (
            "a code bound to another device",
            production().issue(&OTHER_DEVICE, ActivationScope::Beta, None),
            "activation_device_mismatch",
            None,
        ),
        (
            "an expired code",
            production().issue(&THIS_DEVICE, ActivationScope::Beta, Some(1)),
            "activation_expired",
            None,
        ),
    ];

    for (label, code, expected, scope) in table {
        let error = tauri::async_runtime::block_on(activate_with_code(handle.clone(), code))
            .err()
            .unwrap_or_else(|| panic!("{label} is refused"));
        assert_eq!(error.code, expected, "{label}");
        assert_eq!(error.code_scope, scope, "{label}");
    }
    let status = get_activation_status(handle).expect("the service is managed");
    assert_eq!(
        status.state,
        ActivationState::Unactivated,
        "no refusal changed the state"
    );
    assert!(!dir.0.join(ACTIVATION_FILE_NAME).exists());
}

#[test]
fn ipc_a_scope_refusal_names_the_codes_edition() {
    // FR-SH-09-A4/A9 at the command boundary: on a stable build a
    // genuine beta code is refused by scope (the error names the code's
    // own edition), and a development-signed code by its signer.
    let dir = TempDir::new("scopes");
    let clock = ManualClock::new(NOW);
    let app = tauri::test::mock_app();
    let service = tauri::async_runtime::block_on(trusted_service(
        &dir,
        &clock,
        ActivationScope::Stable,
        Ok(THIS_DEVICE),
    ));
    app.manage(service);
    let handle = app.handle().clone();

    let beta = tauri::async_runtime::block_on(activate_with_code(
        handle.clone(),
        production().issue(&THIS_DEVICE, ActivationScope::Beta, None),
    ))
    .expect_err("a beta code is below a stable build");
    assert_eq!(beta.code, "activation_scope_mismatch");
    assert_eq!(beta.code_scope, Some(ActivationScope::Beta));

    let dev_signed = tauri::async_runtime::block_on(activate_with_code(
        handle.clone(),
        development().issue(&THIS_DEVICE, ActivationScope::Stable, None),
    ))
    .expect_err("a development-signed code never activates a stable build");
    assert_eq!(dev_signed.code, "activation_dev_signed");
    assert_eq!(dev_signed.code_scope, Some(ActivationScope::Stable));

    let status = get_activation_status(handle).expect("the service is managed");
    assert_eq!(status.state, ActivationState::Unactivated);
}

#[test]
fn ipc_an_app_without_a_service_reports_no_status_and_a_readable_error() {
    let app = tauri::test::mock_app();
    let handle = app.handle().clone();
    assert_eq!(get_activation_status(handle.clone()), None);
    let error = tauri::async_runtime::block_on(activate_with_code(handle, "LUMI1.AAAA".to_owned()))
        .expect_err("no service, no activation");
    assert_eq!(error.code, "activation_unavailable");
    assert_eq!(error.code_scope, None);
}

// ---------------------------------------------------------------------------
// The gate: refused by the state's own stable code until activated
// ---------------------------------------------------------------------------

#[test]
fn the_gate_refuses_by_capability_until_activated_and_passes_an_unwired_app() {
    let dir = TempDir::new("gate");
    let clock = ManualClock::new(NOW);
    let app = tauri::test::mock_app();
    let service = tauri::async_runtime::block_on(activation_service(&dir, &clock));
    app.manage(Arc::clone(&service));
    let handle = app.handle().clone();

    // Every capability answers the never-activated code, and converts
    // into each command family's error shape.
    for capability in [
        ActivationCapability::Listing,
        ActivationCapability::Scheduled,
    ] {
        let refusal = require_capability(&handle, capability).expect_err("unactivated: refused");
        assert_eq!(refusal.code, "activation_required", "{capability:?}");
        let as_text: String = refusal.into();
        assert!(as_text.starts_with("activation_required"));
    }

    tauri::async_runtime::block_on(activate_with_code(
        handle.clone(),
        production().issue(&THIS_DEVICE, ActivationScope::Beta, None),
    ))
    .expect("activates");
    for capability in [
        ActivationCapability::Listing,
        ActivationCapability::Scheduled,
    ] {
        assert_eq!(
            require_capability(&handle, capability),
            Ok(()),
            "{capability:?}"
        );
    }

    // A harness that manages no activation service did not opt into the
    // gate (the app wiring always manages one).
    let unwired = tauri::test::mock_app();
    assert_eq!(
        require_capability(&unwired.handle().clone(), ActivationCapability::Listing),
        Ok(())
    );
}

/// A defaults source answering the default options.
struct FixedSource;

impl OptionsSource for FixedSource {
    fn defaults(&self) -> Result<lumicatch_lib::core::acquisition::DownloadOptions, DbError> {
        Ok(lumicatch_lib::core::acquisition::DownloadOptions::default())
    }
}

/// The loopback-no-proxy client the engine's downloader needs (a client
/// build needs the process-default rustls provider installed first).
fn loopback_client() -> reqwest::Client {
    if rustls::crypto::CryptoProvider::get_default().is_none() {
        // Deprecated in rustls 0.23.48 for missing post-quantum support;
        // ring stays the choice (rationale at the Cargo.toml rustls pin).
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
    }
    reqwest::Client::builder()
        .no_proxy()
        .build()
        .expect("the loopback client builds")
}

/// A mock app managing a minimal real engine (no adapters registered —
/// nothing here downloads), its task store, and the activation service.
async fn gated_app(
    dir: &TempDir,
    service: Arc<ActivationService>,
) -> tauri::App<tauri::test::MockRuntime> {
    let downloader =
        StreamingDownloader::with_client(loopback_client(), DownloaderConfig::default());
    let tasks = Arc::new(TaskModelStore::new(
        Database::open_in_memory().expect("in-memory db"),
    ));
    let engine = Arc::new(WorkEngine::new(
        Arc::new(AdapterRegistry::new()),
        Arc::new(downloader),
        Arc::new(
            LibraryStore::new(
                Database::open_in_memory().expect("in-memory db"),
                dir.path().join("library"),
            )
            .expect("the library store opens"),
        ),
        Arc::new(FixedSource),
        Arc::clone(&tasks),
    ));
    let app = tauri::test::mock_app();
    app.manage(engine);
    // The task store is managed state: the scheduler's start (and the
    // retry gate's reads) reach it through the app.
    app.manage(tasks);
    app.manage(service);
    app
}

fn is_activation_refusal(error: &CommandError, code: &str) -> bool {
    error.code == code
}

/// A failed item under a task of the given target kind, through the
/// store's own gated transitions: task → resolved target → run → item,
/// failed (the retryable bucket). Answers the item's id — the retry
/// reopens the original run, whose id the task rows know.
fn failed_item(
    store: &Arc<TaskModelStore>,
    kind: lumicatch_lib::platform::contract::TargetKind,
) -> i64 {
    use lumicatch_lib::core::acquisition::task::{ItemState, RunState};
    use lumicatch_lib::platform::contract::{ParsedTarget, PlatformId, TargetRef, WorkId};

    let task_id = store
        .insert_manual_task(
            "https://v.douyin.com/not-a-real-link/",
            &lumicatch_lib::core::acquisition::DownloadOptions::default(),
            None,
        )
        .expect("the task persists");
    store
        .resolve_task_target(
            task_id,
            &ParsedTarget {
                platform: PlatformId::new("douyin"),
                kind,
                reference: TargetRef::Work {
                    work_id: WorkId::new("w-1"),
                },
            },
        )
        .expect("the target resolves");
    let run_id = store.insert_run(task_id).expect("the run queues");
    store
        .transition_run(run_id, RunState::Running)
        .expect("the run starts");
    let item = store
        .insert_item(run_id, "douyin", "w-1")
        .expect("the item is discovered");
    store
        .transition_item(item, ItemState::FetchingMeta, None)
        .expect("the item starts fetching");
    store
        .transition_item(item, ItemState::Failed, Some("network"))
        .expect("the item fails (the retryable bucket)");
    store
        .finish_run(run_id, RunState::Failed, Some("network"))
        .expect("the run judges failed");
    item
}

#[test]
fn the_gate_matrix_lets_single_work_pass_and_refuses_listing_and_scheduled_work() {
    let dir = TempDir::new("matrix");
    let clock = ManualClock::new(NOW);
    let service = tauri::async_runtime::block_on(activation_service(&dir, &clock));
    let app = tauri::async_runtime::block_on(gated_app(&dir, service));
    let handle = app.handle().clone();
    let tasks = Arc::clone(app.state::<Arc<TaskModelStore>>().inner());

    // The standard edition: collecting a single-work link never meets
    // the gate. Plain text is used on purpose: the run's executor
    // refuses it at the parse step, before any fetch, so the proof stays
    // offline — the engine's acceptance is the answer, not a gate
    // refusal.
    let started = tauri::async_runtime::block_on(start_single_work(
        handle.clone(),
        "plain text, not a link".to_owned(),
        None,
        None,
    ))
    .expect("unactivated: a single-work link is the standard edition");
    assert!(started > 0, "a run id: {started}");

    // The retry follows the item's own task: a single-work task's
    // failed item passes the gate and reaches the engine, which reopens
    // the original run (the re-execution refuses at the parse step in
    // the background — offline).
    let single_item = failed_item(
        &tasks,
        lumicatch_lib::platform::contract::TargetKind::SingleWork,
    );
    let _reopened = tauri::async_runtime::block_on(retry_task_item(handle.clone(), single_item))
        .expect("unactivated: a single-work task's retry is the standard edition");

    // The listing creators and the following expansion all refuse
    // before touching the engine: no run row, no task row, no network —
    // the refusal is the command's whole effect.
    let list = tauri::async_runtime::block_on(create_list_task(
        handle.clone(),
        "https://v.douyin.com/not-a-real-author/".to_owned(),
        "author_posts".to_owned(),
        None,
        None,
    ))
    .expect_err("unactivated: a listing target is refused");
    assert!(
        is_activation_refusal(&list, "activation_required"),
        "{list:?}"
    );

    let account = tauri::async_runtime::block_on(create_account_task(
        handle.clone(),
        "account-1".to_owned(),
        "my_likes".to_owned(),
        None,
        None,
    ))
    .expect_err("unactivated: an account listing is refused");
    assert!(
        is_activation_refusal(&account, "activation_required"),
        "{account:?}"
    );

    let following = tauri::async_runtime::block_on(create_following_tasks(
        handle.clone(),
        vec![FollowingAuthorSelectionDto {
            author_id: "author-1".to_owned(),
            display_name: "author".to_owned(),
            posts_url: "https://v.douyin.com/not-a-real-author/".to_owned(),
        }],
        None,
    ))
    .expect_err("unactivated: a following expansion is refused");
    assert!(
        is_activation_refusal(&following, "activation_required"),
        "{following:?}"
    );

    // The scheduled triggers refuse too…
    let schedule = tauri::async_runtime::block_on(create_scheduled_task(
        handle.clone(),
        "https://v.douyin.com/not-a-real-author/".to_owned(),
        "author_posts".to_owned(),
        None,
        None,
        "interval".to_owned(),
        86_400,
    ))
    .expect_err("unactivated: a scheduled trigger is refused");
    assert!(
        is_activation_refusal(&schedule, "activation_required"),
        "{schedule:?}"
    );
    let enable = tauri::async_runtime::block_on(set_schedule_enabled(handle.clone(), 404, true))
        .expect_err("unactivated: enabling a schedule is refused");
    assert!(
        is_activation_refusal(&enable, "activation_required"),
        "{enable:?}"
    );

    // …but disabling a schedule creates no work: it passes the gate and
    // reaches the engine (which answers its own not-found refusal).
    let disable = tauri::async_runtime::block_on(set_schedule_enabled(handle.clone(), 404, false))
        .expect_err("no such task");
    assert!(
        !is_activation_refusal(&disable, "activation_required"),
        "{disable:?}"
    );

    // A listing task's failed item is refused by the gate — the retry
    // follows the item's own task, and here that task is a listing.
    let listing_item = failed_item(
        &tasks,
        lumicatch_lib::platform::contract::TargetKind::AuthorPosts,
    );
    let retry = tauri::async_runtime::block_on(retry_task_item(handle.clone(), listing_item))
        .expect_err("unactivated: a listing task's retry is refused");
    assert!(
        is_activation_refusal(&retry, "activation_required"),
        "{retry:?}"
    );

    // Once activated the same listing call reaches the engine: the
    // refusal (no adapter registered for the link) is the engine's
    // answer, not the gate's.
    tauri::async_runtime::block_on(activate_with_code(
        handle.clone(),
        production().issue(&THIS_DEVICE, ActivationScope::Beta, None),
    ))
    .expect("activates");
    let reached = tauri::async_runtime::block_on(create_list_task(
        handle,
        "https://v.douyin.com/not-a-real-author/".to_owned(),
        "author_posts".to_owned(),
        None,
        None,
    ))
    .expect_err("the engine answers, not the gate");
    assert!(
        !is_activation_refusal(&reached, "activation_required"),
        "{reached:?}"
    );
}

#[test]
fn an_expired_activation_gates_listing_work_with_the_expired_code() {
    let dir = TempDir::new("expired");
    let clock = ManualClock::new(NOW);
    let service = tauri::async_runtime::block_on(activation_service(&dir, &clock));
    let app = tauri::async_runtime::block_on(gated_app(&dir, service));
    let handle = app.handle().clone();

    // FR-SH-09-A5: a code in force until NOW + 100.
    tauri::async_runtime::block_on(activate_with_code(
        handle.clone(),
        production().issue(
            &THIS_DEVICE,
            ActivationScope::Beta,
            Some((NOW + 100) as u32),
        ),
    ))
    .expect("activates");

    // The clock reaches the expiry: the state reads as expired from
    // that instant (ACT-04 — judged on every read).
    clock.set(NOW + 101);
    let status = get_activation_status(handle.clone()).expect("the service is managed");
    assert_eq!(status.state, ActivationState::Expired);

    // The gate answers the expired code — not the never-activated one.
    let refusal =
        require_capability(&handle, ActivationCapability::Listing).expect_err("expired: refused");
    assert_eq!(refusal.code, "activation_gate_expired");

    // Single-work collecting stays open (it never met the gate), and
    // the listing creation answers the same expired code.
    let started = tauri::async_runtime::block_on(start_single_work(
        handle.clone(),
        "plain text, not a link".to_owned(),
        None,
        None,
    ))
    .expect("expired: a single-work link still collects");
    assert!(started > 0, "a run id: {started}");

    let listing = tauri::async_runtime::block_on(create_list_task(
        handle,
        "https://v.douyin.com/not-a-real-author/".to_owned(),
        "author_posts".to_owned(),
        None,
        None,
    ))
    .expect_err("expired: a listing target is refused");
    assert!(
        is_activation_refusal(&listing, "activation_gate_expired"),
        "{listing:?}"
    );
}

#[test]
fn an_unreadable_fingerprint_gates_with_its_own_code_and_no_activation_pointer() {
    let dir = TempDir::new("fingerprint");
    let clock = ManualClock::new(NOW);
    let service = tauri::async_runtime::block_on(trusted_service(
        &dir,
        &clock,
        ActivationScope::Preview,
        Err(
            lumicatch_lib::app::activation::fingerprint::FingerprintError::ReadFailed(
                "the test refuses the read".to_owned(),
            ),
        ),
    ));
    let app = tauri::async_runtime::block_on(gated_app(&dir, service));
    let handle = app.handle().clone();

    // ACT-06: the state is the degraded one, with no device code to
    // show and no code scope.
    let status = get_activation_status(handle.clone()).expect("the service is managed");
    assert_eq!(status.state, ActivationState::FingerprintUnavailable);
    assert_eq!(status.device_code, None);
    assert_eq!(status.code_scope, None);

    // The gate answers its own stable code, and its copy never points
    // the user at activation — that path is closed in this state.
    let refusal = require_capability(&handle, ActivationCapability::Listing)
        .expect_err("unreadable: refused");
    assert_eq!(refusal.code, "activation_gate_fingerprint_unavailable");
    assert!(!refusal.message.contains("activation code"));

    // Single-work collecting stays open, and a scheduling trigger
    // answers the same unreadable-identifier code.
    let started = tauri::async_runtime::block_on(start_single_work(
        handle.clone(),
        "plain text, not a link".to_owned(),
        None,
        None,
    ))
    .expect("unreadable identifier: a single-work link still collects");
    assert!(started > 0, "a run id: {started}");

    let enable = tauri::async_runtime::block_on(set_schedule_enabled(handle, 404, true))
        .expect_err("unreadable identifier: a scheduled trigger is refused");
    assert!(
        is_activation_refusal(&enable, "activation_gate_fingerprint_unavailable"),
        "{enable:?}"
    );
}

// ---------------------------------------------------------------------------
// ACT-04: the scheduler's lifecycle follows the activation
// ---------------------------------------------------------------------------

#[test]
fn the_scheduler_lifecycle_follows_the_activation() {
    let dir = TempDir::new("lifecycle");
    let clock = ManualClock::new(NOW);
    let service = tauri::async_runtime::block_on(activation_service(&dir, &clock));
    let app = tauri::async_runtime::block_on(gated_app(&dir, service));
    let handle = app.handle().clone();

    // Nothing runs while no activation is in force (ACT-04: the startup
    // wiring never started one) — the load-shrink monitor rides the same
    // lifecycle (T 4.7 / TSK-13: unactivated, no sampler and no shrink
    // logic exists in the process).
    assert!(!scheduler_running(&handle));
    assert!(!shrink_monitor_running(&handle));

    // The activation command starts the scheduler.
    tauri::async_runtime::block_on(activate_with_code(
        handle.clone(),
        production().issue(
            &THIS_DEVICE,
            ActivationScope::Beta,
            Some((NOW + 3_600) as u32),
        ),
    ))
    .expect("activates");
    assert!(
        scheduler_running(&handle),
        "the scheduler follows the activation"
    );
    assert!(
        shrink_monitor_running(&handle),
        "the load-shrink monitor follows the activation (T 4.7)"
    );

    // A second code entered while already activated starts no second
    // scheduler: the start is idempotent.
    let second = tauri::async_runtime::block_on(activate_with_code(
        handle.clone(),
        production().issue(&THIS_DEVICE, ActivationScope::Stable, None),
    ))
    .expect("a second valid code re-activates");
    assert_eq!(second.state, ActivationState::Activated);
    assert!(
        !tauri::async_runtime::block_on(ensure_started_with(&handle, Duration::from_millis(50))),
        "a running scheduler is never started twice"
    );
    assert!(scheduler_running(&handle));

    // An in-force recheck neither stops the scheduler nor announces.
    assert!(!recheck_activation(&handle));
    assert!(scheduler_running(&handle));

    // A time-limited code takes the record back; once its window
    // passes, the one-step recheck stops the scheduler and clears the
    // cooldown overrides the scheduler published (ACT-04: a tripped
    // breaker rests the default ten minutes again, not one scheduling
    // period).
    tauri::async_runtime::block_on(activate_with_code(
        handle.clone(),
        production().issue(
            &THIS_DEVICE,
            ActivationScope::Beta,
            Some((NOW + 3_600) as u32),
        ),
    ))
    .expect("a time-limited code re-activates");
    assert!(scheduler_running(&handle));
    clock.set(NOW + 3_601);

    let mut overrides = HashMap::new();
    overrides.insert("douyin".to_owned(), Duration::from_secs(86_400));
    let engine = Arc::clone(app.state::<Arc<WorkEngine>>().inner());
    engine.breakers().set_cooldown_overrides(overrides);
    assert_eq!(
        engine.breakers().cooldown_override("douyin"),
        Some(Duration::from_secs(86_400)),
        "the override is in place before the stop"
    );

    assert!(
        recheck_activation(&handle),
        "the lapsed recheck stops the scheduler"
    );
    assert!(!scheduler_running(&handle));
    assert!(
        !shrink_monitor_running(&handle),
        "the load-shrink monitor stops with the scheduler (T 4.7)"
    );
    assert_eq!(
        engine.breakers().cooldown_override("douyin"),
        None,
        "the stop cleared the cooldown overrides the scheduler published"
    );
}

#[test]
fn the_expiry_monitor_stops_the_scheduler_on_its_next_recheck() {
    let dir = TempDir::new("monitor");
    let clock = ManualClock::new(NOW);
    let service = tauri::async_runtime::block_on(activation_service(&dir, &clock));
    let app = tauri::async_runtime::block_on(gated_app(&dir, service));
    let handle = app.handle().clone();

    // The monitor's test seam: the re-check interval as a parameter.
    // The service is activated directly (the command path is pinned
    // above), then the scheduler starts with a fast monitor.
    let service = Arc::clone(app.state::<Arc<ActivationService>>().inner());
    tauri::async_runtime::block_on(async {
        service
            .activate(&production().issue(
                &THIS_DEVICE,
                ActivationScope::Beta,
                Some((NOW + 100) as u32),
            ))
            .await
            .expect("activates")
    });
    assert!(tauri::async_runtime::block_on(ensure_started_with(
        &handle,
        Duration::from_millis(20)
    )));
    assert!(scheduler_running(&handle));

    // The scheduler published one scheduling period as a platform's
    // cooldown; the monitor's stop must clear it back to the default.
    let mut overrides = HashMap::new();
    overrides.insert("douyin".to_owned(), Duration::from_secs(86_400));
    let engine = Arc::clone(app.state::<Arc<WorkEngine>>().inner());
    engine.breakers().set_cooldown_overrides(overrides);

    // The clock passes the window: the monitor's next re-check finds
    // the lapse, stops the scheduler and clears the overrides
    // (ACT-04's accepted window: one re-check interval).
    clock.set(NOW + 101);
    let deadline = Instant::now() + Duration::from_secs(10);
    while scheduler_running(&handle) {
        assert!(
            Instant::now() < deadline,
            "the monitor's next recheck never stopped the scheduler"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        engine.breakers().cooldown_override("douyin"),
        None,
        "the monitor's stop cleared the published cooldown overrides"
    );

    // And it stays stopped — no restart without an activation.
    std::thread::sleep(Duration::from_millis(80));
    assert!(!scheduler_running(&handle));
}

// ---------------------------------------------------------------------------
// The downloaded library stays available while unactivated
// ---------------------------------------------------------------------------

/// A mock app managing an in-memory library with one downloaded entry,
/// and the unactivated activation service.
fn library_app(
    dir: &TempDir,
    service: Arc<ActivationService>,
) -> tauri::App<tauri::test::MockRuntime> {
    let root = dir.path().join("library");
    let store = LibraryStore::new(
        Database::open_in_memory().expect("in-memory db"),
        root.clone(),
    )
    .expect("the library store opens");
    let video = root.join("douyin/author_a-1/post/w0/w0.mp4");
    std::fs::create_dir_all(video.parent().expect("the work directory")).expect("the directory");
    std::fs::write(&video, b"video bytes").expect("the file");
    store
        .register_work(&RegisterInput {
            platform: "douyin".to_owned(),
            work_id: "w0".to_owned(),
            author_name: "author".to_owned(),
            author_id: Some("a-1".to_owned()),
            title: Some("a downloaded work".to_owned()),
            description: None,
            published_at: Some(1_700_000_000),
            media_type: WorkKind::Video,
            mode: Some(ListMode::Post),
            account_id: None,
            run_id: None,
            raw_json: None,
            actual_quality: None,
            watermarked: false,
            files: vec![RegisterFile {
                size: 11,
                path: video,
            }],
        })
        .expect("the entry registers");

    let app = tauri::test::mock_app();
    app.manage(Arc::new(store));
    app.manage(service);
    app
}

fn every_entry() -> LibraryQuery {
    LibraryQuery {
        platform: None,
        author_id: None,
        mode: None,
        media_type: None,
        search: None,
        tags: Vec::new(),
        tag_match: None,
        group_id: None,
        offset: 0,
        limit: 60,
    }
}

#[test]
fn the_downloaded_library_stays_readable_while_unactivated() {
    let dir = TempDir::new("library");
    let clock = ManualClock::new(NOW);
    let service = tauri::async_runtime::block_on(activation_service(&dir, &clock));
    let app = library_app(&dir, service);
    let handle = app.handle().clone();

    let status = get_activation_status(handle.clone()).expect("the service is managed");
    assert_eq!(status.state, ActivationState::Unactivated);
    let page = tauri::async_runtime::block_on(query_library(handle.clone(), every_entry()))
        .expect("the library answers while unactivated");
    assert_eq!(page.total, 1);

    // A refused activation changes nothing for the library.
    let refused =
        tauri::async_runtime::block_on(activate_with_code(handle.clone(), "not a code".to_owned()))
            .expect_err("the hostile code is refused");
    assert_eq!(refused.code, "activation_invalid_code");
    let page = tauri::async_runtime::block_on(query_library(handle.clone(), every_entry()))
        .expect("the library answers after a refused activation");
    assert_eq!(page.total, 1);

    // And a device-bound code from another machine is refused the same
    // way (FR-SH-09-A2) — the library is still the user's.
    let refused = tauri::async_runtime::block_on(activate_with_code(
        handle.clone(),
        production().issue(&OTHER_DEVICE, ActivationScope::Beta, None),
    ))
    .expect_err("another device's code is refused");
    assert_eq!(refused.code, "activation_device_mismatch");
    let page = tauri::async_runtime::block_on(query_library(handle, every_entry()))
        .expect("the library answers");
    assert_eq!(page.total, 1);
}
