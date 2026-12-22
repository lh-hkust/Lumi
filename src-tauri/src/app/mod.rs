//! Application lifecycle, configuration, and single-instance ownership.
//!
//! The startup flow converges here: [`startup::run_startup_sequence`]
//! runs the fixed init order (logging → config → tray) as the *first
//! action of the Tauri setup callback* — see `startup` for why that
//! position is the clean one — then the builder is assembled with
//! single-instance first and run. Closing the main window no longer
//! exits: the window-event router below prevents the default close and
//! hands the decision to the tray module (hide / minimize / exit per
//! `shell.close_behavior`, FR-SH-02); the exit-guard every quit path
//! consults lives in [`shutdown`].
//!
//! ## Desktop-only assembly (T 6.2 / FR-MD-02-A3)
//!
//! The desktop shell's exclusive surfaces — the single-instance lock,
//! autostart, the updater, the tray and its badge, the OS directory
//! picker — are gated with `#[cfg(desktop)]` (the alias tauri-build
//! defines from the target OS) and their crates live under the matching
//! Cargo target table. On a mobile target the same engine starts in the
//! mobile shell's shape: no lock, no login entry, no in-app updater, no
//! tray; the window simply shows. Every gate sits in this assembly
//! layer — the four core contexts compile unconditionally.

pub mod activation;
pub mod autostart;
pub mod clipboard;
pub mod data_dir;
#[cfg(any(debug_assertions, feature = "bench-fixture"))]
pub mod fixture;
// T 6.3 (FR-MD-03-A3): the mobile shell's foreground fact — the module
// compiles everywhere (its unit table runs on the desktop host), the
// wiring arms below are the desktop/mobile gates.
pub mod lifecycle;
pub mod load_shrink;
pub mod locale;
pub mod logging;
pub mod notification;
pub mod scheduler_lifecycle;
pub mod shutdown;
pub mod single_instance;
pub mod startup;
#[cfg(desktop)]
pub mod tray;
#[cfg(desktop)]
pub mod tray_badge;
#[cfg(desktop)]
pub mod update;

use std::sync::Arc;

use tauri::{Emitter, Manager, Runtime};

use crate::app::activation::FingerprintError;
use crate::app::activation::{
    build_scope, build_trust_anchors, machine_fingerprint, ActivationService,
};

pub(crate) use data_dir::resolve_data_dir;

// Resolves the application data directory (T 4.4 moved the body to
// `data_dir`, whose module docs hold the truth table):
//
// 1. the `LUMICATCH_DATA_DIR` override — the dev-fixture sandbox lane,
//    outranking everything so a test sandbox is never misread as
//    portable;
// 2. the **portable marker** (`portable.marker` beside the executable)
//    — portable mode pins the data directory to `<exe dir>/data`
//    (FR-SH-05, the portable/installed coexistence ruling: 标记优先于
//    appdata);
// 3. Tauri's `app_data_dir()` — the installed layout.
//
// Callers are unchanged since audit r1: logging, config, the engine and
// account wirings, and the activation state all resolve through here,
// so the whole data story (DB / logs / config / the default library
// root, which is data-dir-relative) follows the one decision.

/// Release-startup idempotent purge: deletes fixture-platform rows from
/// `library_entry`, `task`, `run_item`, and `account`.
///
/// Dev fixture seeds are isolated by `LUMICATCH_DATA_DIR`, but a prior dev
/// run that shared the real `app_data_dir` may have left fixture rows in
/// the production database — this sweep removes them on every release
/// startup so the pollution does not persist or spread.
///
/// Idempotent: a no-op when no fixture rows exist (and silent — no log
/// line is emitted for a zero-count purge). When rows are deleted, the
/// per-table counts are logged via `tracing::info`.
///
/// Delete order is foreign-key-driven (fix/purge-fk-order, cross-review
/// B2): the bundled SQLite is compiled with
/// `-DSQLITE_DEFAULT_FOREIGN_KEYS=1` and the engine layer never turns
/// the pragma off, so every connection enforces the schema's
/// references — `run_item.run_id → run(id)`, `run.task_id → task(id)`
/// and `incremental_cursor.task_id → task(id)`, none with CASCADE.
/// A fixture task referenced by a leftover run therefore cannot be
/// deleted until its child rows are gone: children first
/// (`run_item` → `run` → `incremental_cursor`), then `task`, then the
/// FK-free `library_entry` / `account` sweeps. Deleting `task` first
/// failed with `FOREIGN KEY constraint failed`, which surfaced as a
/// setup-hook panic at startup.
pub fn purge_fixture_rows(
    db: &crate::storage::database::Database,
) -> Result<(), crate::storage::database::DbError> {
    db.with_conn(|conn| {
        // The account table is created lazily by AccountStore, which
        // may not have run yet at purge time. The other tables are
        // created by numbered migrations that Database::open already
        // applied. Creating the account table here is idempotent
        // (IF NOT EXISTS). The DDL is the same constant AccountStore
        // uses, so the purge step never drifts from the live schema.
        conn.execute_batch(crate::account::store::ACCOUNT_DDL)?;
        // The literal 'fixture' below mirrors `app::fixture::FIXTURE_PLATFORM`'s
        // value ("fixture"). The fixture module is debug-only
        // (`#[cfg(debug_assertions)]`), so it cannot be referenced here in
        // release builds — the value is asserted at compile time in the
        // fixture module to prevent drift.
        //
        // The `run` and `incremental_cursor` tables carry no platform
        // column, so the fixture subtree under them is scoped by
        // ownership: the runs and cursors of fixture tasks. `run_item`
        // keeps the original platform sweep AND adds the ownership
        // scope — the platform arm covers items the fixture adapter
        // seeded under any run, the ownership arm guarantees every
        // item of a fixture-task run is gone before the run itself is
        // deleted (the FK-unblocking set).
        let items = conn.execute(
            "DELETE FROM run_item WHERE platform = 'fixture'
                OR run_id IN (SELECT id FROM run
                              WHERE task_id IN (SELECT id FROM task
                                                WHERE platform = 'fixture'))",
            [],
        )?;
        let runs = conn.execute(
            "DELETE FROM run WHERE task_id IN (SELECT id FROM task
                                               WHERE platform = 'fixture')",
            [],
        )?;
        let cursors = conn.execute(
            "DELETE FROM incremental_cursor WHERE task_id IN (SELECT id FROM task
                                                             WHERE platform = 'fixture')",
            [],
        )?;
        let tasks = conn.execute("DELETE FROM task WHERE platform = 'fixture'", [])?;
        // Neither `library_entry` nor `account` is referenced by a
        // foreign key (the 004 schema documents task's account binding
        // as FK-free, and library_entry carries plain columns), so the
        // platform sweeps are order-independent.
        let library = conn.execute("DELETE FROM library_entry WHERE platform = 'fixture'", [])?;
        let accounts = conn.execute("DELETE FROM account WHERE platform = 'fixture'", [])?;
        let total = library + tasks + items + runs + cursors + accounts;
        if total > 0 {
            tracing::info!(
                items,
                runs,
                cursors,
                tasks,
                library,
                accounts,
                total,
                "fixture-platform rows purged (release startup idempotent cleanup)"
            );
        }
        Ok(())
    })
}

/// Build and run the Tauri application shell.
///
/// Startup failure is unrecoverable, so the error is surfaced via `expect`
/// instead of being swallowed; it is also reported through the tracing
/// layer once that exists (T 0.5).
pub fn run() {
    // The library media scheme (T U.17b) is registered before the
    // plugins: it is a protocol handler, not a plugin, and must be on
    // the builder before the first webview is created.
    let builder = crate::ui::library_media::register(tauri::Builder::default());
    // T 6.2 (FR-MD-02-A3): the single-instance lock is a desktop plugin
    // (the official support table lists it "No support" on android and
    // ios, and the crate compiles to nothing there). On mobile the OS
    // already runs one instance of an app, so there is nothing to take
    // its place — the builder simply starts without it.
    #[cfg(desktop)]
    let builder = builder
        // Single-instance must be the FIRST registered plugin so a second
        // launch exits before other plugins initialize (FR-SH-13).
        .plugin(single_instance::plugin());
    // T 4.2 (FR-SH-12): the system notification channel off Windows.
    // Registered for its Rust-side API only (`NotificationExt`, driven by
    // `notification::dispatch`); the frontend never calls the plugin's
    // commands, so no capability grants them. T 4.2b (FR-SH-12-H1): on
    // Windows the app posts toasts through tauri-winrt-notification
    // directly instead (`notification::winrt` — the plugin's desktop
    // channel reports no clicks back, so the direct crate carries the
    // click callback that makes click-to-navigate possible), so the
    // plugin is registered only where it sends.
    #[cfg(not(windows))]
    let builder = builder.plugin(tauri_plugin_notification::init());
    let builder = builder
        // T 4.1 (FR-SH-03): the clipboard read lane. Registered for its
        // Rust-side API only (`app::clipboard` reads through the plugin's
        // managed state — the listener's tick and the tray's
        // paste-and-collect); the frontend never calls the plugin's
        // commands, so no capability grants them.
        .plugin(tauri_plugin_clipboard_manager::init());
    // T 6.2 (FR-MD-02-A3): the two lanes below are desktop-exclusive
    // plugins (autostart and updater: "No support" on android and ios in
    // the official support table), so they bind in their own `let` under
    // a `#[cfg(desktop)]` statement gate (an attribute on a method-chain
    // link is not stable Rust). The desktop registration order is the one
    // it always was: single instance → notification (off Windows) →
    // clipboard → autostart → updater; the mobile shell registers neither.
    #[cfg(desktop)]
    let builder = builder
        // T 4.4 (FR-SH-07): the autostart registration lane. Registered
        // for its Rust-side API only (`app::autostart` drives the manager
        // through `ui::autostart`'s two commands, keeping the stored
        // switch and the OS login entry in lockstep); the frontend never
        // calls the plugin's commands, so no capability grants them (the
        // notification and clipboard plugins' precedent). The builder
        // carries the `--lumicatch-autostart` argument so the OS login
        // entry's launch is recognizable: a boot launch keeps the main
        // window hidden (FR-SH-07 自启后静默进托盘), every other launch
        // shows it — see `init_app_state`'s window step.
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            Some(vec![autostart::AUTOSTART_ARG]),
        ))
        // T 4.5 (FR-SH-06): the update lane. Registered for its
        // Rust-side API only (`UpdaterExt`, driven by the commands in
        // `ui::update`); the frontend never calls the plugin's own
        // commands, so no capability grants them. The bare plugin: the
        // endpoint and the public key are per-lane decisions, applied
        // through the updater builder on every check.
        .plugin(crate::app::update::plugin());
    builder
        // Fixed init order inside setup: logging → config → tray (see
        // startup.rs), then settings-driven logging tuning, then the
        // acquisition engine (T 1.8), then the account login surface
        // (T 1.9).
        .setup(init_app_state)
        // Close-to-tray (FR-SH-02) for the main window; abort detection
        // (J4-E) for the login window — the app owns both outcomes.
        .on_window_event(route_window_event)
        .invoke_handler(tauri::generate_handler![
            crate::ui::activation::get_activation_status,
            crate::ui::activation::activate_with_code,
            crate::ui::settings::get_setting,
            crate::ui::settings::set_setting,
            // T 6.3 (FR-MD-03-A2): the shell's capability declaration —
            // the DTO the frontend trims its desktop-only options
            // against (updater / autostart / tray / library-root picker).
            // Registered on every shell: the mobile build answers
            // all-false through the same channel, never a frontend
            // platform branch.
            crate::ui::settings::get_shell_capabilities,
            crate::ui::settings::get_setting_i64,
            crate::ui::settings::set_setting_i64,
            crate::ui::settings::get_setting_bool,
            crate::ui::settings::set_setting_bool,
            crate::ui::autostart::get_autostart_enabled,
            // T 6.2 (FR-MD-02-A3): the desktop-only command surface — the
            // registration write (the OS login entry does not exist on a
            // mobile shell), the tray menu refresh, and the update lane.
            #[cfg(desktop)]
            crate::ui::autostart::set_autostart_enabled,
            crate::ui::settings::get_paste_history,
            crate::ui::settings::record_paste_history,
            crate::ui::settings::set_concurrency_limit,
            crate::ui::settings::get_concurrency_limit,
            crate::ui::settings::set_battery_idle_protection,
            crate::ui::settings::get_battery_idle_protection,
            crate::ui::settings::get_library_directory,
            #[cfg(desktop)]
            crate::ui::settings::pick_library_directory,
            crate::ui::window_theme::sync_window_theme,
            crate::ui::vibrancy::get_vibrancy_state,
            crate::ui::vibrancy::sync_vibrancy,
            crate::ui::logging::get_log_directory,
            #[cfg(desktop)]
            crate::ui::tray::refresh_tray_menu,
            crate::ui::acquisition::start_single_work,
            crate::ui::acquisition::get_work_status,
            crate::ui::acquisition::list_work_runs,
            crate::ui::acquisition::preview_work,
            crate::ui::acquisition::probe_listing,
            crate::ui::acquisition::create_list_task,
            crate::ui::acquisition::create_account_task,
            crate::ui::acquisition::list_following_page,
            crate::ui::acquisition::create_following_tasks,
            crate::ui::acquisition::preview_naming,
            crate::ui::acquisition::reveal_path,
            #[cfg(debug_assertions)]
            crate::ui::acquisition::dev_inject_smart_bar_url,
            #[cfg(debug_assertions)]
            crate::ui::acquisition::dev_bridge_canary,
            crate::ui::tasks::list_task_runs,
            crate::ui::tasks::get_task_run,
            crate::ui::tasks::task_run_items,
            crate::ui::tasks::retry_task_item,
            crate::ui::tasks::cancel_task_run,
            crate::ui::tasks::bind_task_account,
            crate::ui::schedules::list_schedules,
            crate::ui::schedules::schedule_runs,
            crate::ui::schedules::set_schedule_enabled,
            crate::ui::schedules::update_schedule,
            crate::ui::schedules::create_scheduled_task,
            crate::ui::library::query_library,
            crate::ui::library::library_facets,
            crate::ui::library::read_library_file,
            crate::ui::library::library_entry_detail,
            #[cfg(any(debug_assertions, feature = "bench-fixture"))]
            crate::ui::library::sample_collect_link,
            crate::ui::organize::list_library_tags,
            crate::ui::organize::list_library_groups,
            crate::ui::organize::describe_library_entries,
            crate::ui::organize::tag_library_entries,
            crate::ui::organize::untag_library_entries,
            crate::ui::organize::rename_library_tag,
            crate::ui::organize::delete_library_tag,
            crate::ui::organize::create_library_group,
            crate::ui::organize::rename_library_group,
            crate::ui::organize::delete_library_group,
            crate::ui::organize::add_library_entries_to_group,
            crate::ui::organize::remove_library_entries_from_group,
            crate::ui::organize::query_library_keys,
            crate::ui::cleanup::remove_library_entries,
            crate::ui::cleanup::delete_library_orphan,
            crate::ui::recovery::detect_restore_offer,
            crate::ui::recovery::import_manifest,
            crate::ui::recovery::verify_library,
            crate::ui::recovery::redownload_missing,
            crate::ui::recovery::register_orphan,
            crate::ui::account::open_login_window,
            crate::ui::account::list_accounts,
            crate::ui::account::paste_cookie,
            crate::ui::account::import_cookies_txt,
            crate::ui::account::rename_account_label,
            crate::ui::account::relogin_account,
            crate::ui::account::preview_delete_account,
            crate::ui::account::delete_account,
            #[cfg(desktop)]
            crate::ui::update::check_for_updates,
            #[cfg(desktop)]
            crate::ui::update::download_update,
            #[cfg(desktop)]
            crate::ui::update::install_update
        ])
        .run(tauri::generate_context!())
        .expect("error while running the LumiCatch application");
}

/// First action of the setup callback: the fixed startup sequence.
///
/// The sequence owns everything from logging to the tray (the settings
/// store open moved inside it with T 0.4 so the tray step can read
/// `ui.language` — see `startup` for the order rationale), including the
/// settings-driven logging tuning (`log.level`, retention sweep) that
/// runs between config and tray. T 1.8 appends the acquisition engine
/// as the last step (see [`init_engine_state`]) — it needs the settings
/// store the config step just injected — and T 1.9 appends the account
/// login surface (see [`init_account_state`]).
///
/// T 3.7 (TSK-06): the sequence's **return is "启动完成"** — every
/// managed service is assembled by then (logging → config → tray →
/// engine → account →, when activation is in force, the scheduler), and
/// the scheduler's catch-up window opens 30s from that instant
/// ([`SchedulerHandle::mark_startup_complete`], called by the start).
fn init_app_state(app: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    startup::run_startup_sequence(app.handle())?;
    // M7 T7.3 (design §4.2): the native chrome material is applied on the
    // main thread HERE — after the startup sequence opened the settings
    // store, BEFORE the window is shown below — so the material is in place
    // before the first paint (the M6 anti-flash contract extended). Degrades
    // never fails: every unsupported/failure lane lands on the M6 CSS chrome.
    crate::ui::vibrancy::init(app.handle());
    // T 4.4 (FR-SH-07 自启后静默进托盘): the window is created invisible
    // (tauri.conf.json) and shown here unless the launch came from the
    // OS login entry — a boot launch keeps it hidden with the tray as the
    // resident surface, every other launch shows it. Showing this early
    // in the setup callback keeps the previously-visible-at-creation
    // timing (the webview loads while the rest of the init runs).
    show_main_window_unless_autostarted(app.handle());
    // T 4.2 (FR-SH-12): the notification channel and the tray badge's
    // state — installed before the engine exists, so the very first
    // `run_finished` already finds them.
    notification::init(app.handle());
    // T 6.3 (FR-MD-03-A3): the mobile shell's foreground fact — the
    // notification foreground gate's mobile source (the desktop shell
    // reads the window focus instead; `dispatch::watching_now`'s cfg
    // arms). Managed before any notification lane can consult it.
    #[cfg(not(desktop))]
    lifecycle::init(app.handle());
    #[cfg(desktop)]
    app.manage(tray_badge::TrayBadge::default());
    // T 4.6 (FR-SH-09): the activation state — managed before any IPC
    // surface exists, so the very first command already meets the gate.
    init_activation_state(app.handle());
    // T 3.4's assembly order: the engine is built first (its session
    // source starts as the shared slot below), the account service
    // second — and `init_account_state` fills the slot plus swaps the
    // real task bindings in. No run can observe the gap: no IPC
    // surface and no scheduler exists until this setup callback
    // returns.
    let session_slot: Arc<std::sync::OnceLock<Arc<crate::account::AccountService>>> =
        Arc::new(std::sync::OnceLock::new());
    let tasks = init_engine_state(app, Arc::clone(&session_slot))?;
    init_account_state(app, tasks, session_slot)?;
    // T 4.6 (FR-SH-09 ACT-04): the scheduler exists only while
    // activation is in force. TSK-06's 启动完成 instant is the setup
    // callback's end, announced by the start itself when it happens.
    // Backend-only by design (the module docs of `core::scheduler` spell
    // the tradeoff: the webview's remaining load is light and covered by
    // the 30s grace, while coupling the scheduler to a frontend signal
    // would break it whenever the webview failed to load).
    let activated = app
        .try_state::<Arc<crate::app::activation::ActivationService>>()
        .is_some_and(|service| service.is_activated());
    if activated {
        tauri::async_runtime::block_on(scheduler_lifecycle::ensure_started(app.handle()));
    } else {
        tracing::info!(
            "the scheduler is not started: activation is not in force (FR-SH-09 ACT-04)"
        );
    }
    // T 4.1 (FR-SH-03): the clipboard listener — started last, once every
    // managed service it reads (the settings store, the engine, the
    // notification channel, the clipboard plugin's state) exists. The
    // first tick only establishes the baseline, so nothing in the
    // clipboard at startup is ever collected.
    clipboard::start_listener(app.handle().clone());
    Ok(())
}

/// The engine's session source until the account service lands (T 3.4):
/// a shared slot the account wiring fills once. Before the fill the
/// answers are `Missing` (no account-bound task can exist yet — no
/// creation passed a gate, and no run exists before the setup returns);
/// after the fill it delegates to the real service.
struct SharedSessionSource(Arc<std::sync::OnceLock<Arc<crate::account::AccountService>>>);

#[async_trait::async_trait]
impl crate::account::RunSessionSource for SharedSessionSource {
    async fn creation_gate(
        &self,
        account_id: &str,
    ) -> Result<crate::account::CreationGate, crate::account::SupplyError> {
        match self.0.get() {
            Some(service) => service.creation_gate(account_id).await,
            None => Ok(crate::account::CreationGate::Missing {
                account_id: account_id.to_owned(),
            }),
        }
    }

    async fn provide_session(
        &self,
        account_id: &str,
    ) -> Result<crate::account::RunSession, crate::account::SupplyError> {
        match self.0.get() {
            Some(service) => service.provide_session(account_id).await,
            None => Ok(crate::account::RunSession::Missing {
                account_id: account_id.to_owned(),
            }),
        }
    }
}

/// The T 1.8 engine wiring: assembles the acquisition engine (the
/// single-work pipeline's collaborators) and injects it as managed
/// state for the IPC commands; returns the task-model store for the
/// account wiring (and manages it as state, for the scheduler start).
/// The scheduler itself is started by [`init_app_state`] through
/// `scheduler_lifecycle`, only while activation is in force (T 4.6).
///
/// * the **adapter registry** registers the douyin adapter — its first
///   real registration (the "the first real adapter adds its `register`
///   call in the wiring that builds the app's registry" note of
///   `platform/mod.rs`);
/// * the **library store** opens its own SQLite connection on the same
///   database file the startup sequence opened (WAL — concurrent
///   connections are the mode; `SettingsStore` owns its connection
///   privately, so sharing one connection is not an option), rooted at
///   the resolved library root (`library.root` setting, else the
///   documented default);
/// * the **options source** reads the `download.*` global defaults over
///   a second connection (same reason);
/// * the **downloader** is the one pooled client for the app's
///   lifetime (T 1.5's cost note), production timeouts.
///
/// The one-shot opens, the directory creation, and the T 2.4 crash-recovery
/// sweep (one bounded SQLite pass over the non-terminal runs plus one
/// library-root `.part` walk, blocking — the sweep must complete before
/// the engine is managed, or a fresh trigger could coalesce onto a
/// zombie run or race the `.part` cleanup) are the synchronous storage
/// work here, mirroring `init_config`'s stance. A failure aborts startup
/// with the readable chain — after `init_config` validated the database
/// file, what can still fail here is the user-configured library root
/// (rejected with a readable error rather than silently archiving
/// elsewhere) or the crash sweep's store half (the task tables are
/// unreadable; the file half of the sweep never fails — it logs and
/// skips).
fn init_engine_state(
    app: &mut tauri::App,
    session_slot: Arc<std::sync::OnceLock<Arc<crate::account::AccountService>>>,
) -> Result<Arc<crate::core::acquisition::TaskModelStore>, Box<dyn std::error::Error>> {
    let handle = app.handle();
    let data_dir = resolve_data_dir(handle)?;
    let db_path = data_dir.join(ENGINE_DB_FILE_NAME);

    // Release-only idempotent purge (audit r1, channel 1): remove any
    // fixture-platform rows a prior dev run may have left in the real
    // app_data_dir before LUMICATCH_DATA_DIR isolation existed. Dev builds
    // never need this (the dev lane is gated out of release, and dev runs
    // redirect to a sandbox directory); the purge is silent when no rows
    // match.
    #[cfg(not(debug_assertions))]
    {
        let purge_db = crate::storage::database::Database::open(&db_path)?;
        purge_fixture_rows(&purge_db)?;
    }

    let default_root = data_dir.join(crate::storage::library::DEFAULT_LIBRARY_DIR_NAME);

    let settings = crate::storage::settings::SettingsStore::open(&db_path)?;
    let library_root = crate::storage::library::resolve_library_root(&settings, &default_root)?;
    // T 2.3 (TSK-05): the persisted concurrency limit, read before the
    // settings handle moves into the options source — applied below,
    // after the engine is assembled and before it is managed (no run
    // can race the first adjustment).
    let stored_concurrency = crate::core::acquisition::throttle::persisted_limit(&settings);
    // T B2-01 (U16-A1 B2: 重启后保持暂停): the persisted pause bit, read
    // in the same one-shot window — applied below, after the engine is
    // assembled and before any run can spawn (the persisted_limit
    // precedent; a missing or damaged row keeps the documented default,
    // running).
    let stored_paused = crate::core::acquisition::throttle::persisted_paused(&settings);
    // T B2-02 (TSK-10 可配置关闭): the battery guard's live enable bit,
    // initialized from the persisted row in the same one-shot window (the
    // rule's default: protection on); the settings command flips it live,
    // the scheduler's idle wrapper (whenever it starts) reads the share.
    let battery_protection = crate::core::scheduler::persisted_battery_protection(&settings);
    let library = Arc::new(crate::storage::library::LibraryStore::new(
        crate::storage::database::Database::open(&db_path)?,
        library_root,
    )?);
    // T 2.8: the browse/search commands share the engine's store — the
    // same `Arc<LibraryStore>`, so registrations and queries observe one
    // SQLite truth (WAL, concurrent connections being the mode here).
    app.manage(Arc::clone(&library));
    let options_source = crate::core::acquisition::SettingsOptionsSource::new(settings);
    // T 2.1: the task-model store (task/run/run_item) — its own
    // connection on the same database file (WAL; the same mode the
    // library and settings stores use).
    let tasks = Arc::new(crate::core::acquisition::TaskModelStore::new(
        crate::storage::database::Database::open(&db_path)?,
    ));
    // T 4.2 (FB-06): the task table is managed state as well — the
    // notification module reads a run's account binding from it when a
    // run fails on an expired sign-in. The engine keeps its own clone.
    // T 4.6 (FR-SH-09 ACT-04): the scheduler lifecycle reads the same
    // managed store, so a later activation can rebuild the scheduler
    // without re-opening the database — one registration, two
    // Shell-lane readers.
    app.manage(Arc::clone(&tasks));

    let mut registry = crate::platform::AdapterRegistry::new();
    // T U.19 (方案一 §3): the bridge profile book — the hidden window's
    // owner accounting. The login landing records into it (login.rs's
    // `land_outcome` LoggedIn arm — the single point, covering the
    // new-row and the recovery lanes); the bridge client reads it.
    // Managed unconditionally: the book is cheap state, and the login
    // landing records even when no bridge client exists (the default
    // lane — the book is the future T U.20 injection's data, already
    // truthful).
    let bridge_book = Arc::new(crate::account::bridge_window::BridgeProfileBook::default());
    app.manage(Arc::clone(&bridge_book));
    // T U.19: the hidden bridge window's lifetime signal (the LoginWatch
    // pattern — the window-event router marks it closed).
    app.manage(crate::account::bridge_window::BridgeWatch::default());
    // T U.19's mock bridge lane (`LUMICATCH_MOCK_BRIDGE=1`, debug builds
    // only — the mock_login.rs lane pattern): the **real** hidden-window
    // client pointed at the mock bridge page served on loopback (the
    // record/replay mock page), so the dev run walks the real WebView +
    // the real initialization script + the real eval round-trip with zero
    // platform traffic (design §5.3). The default lane keeps the NoBridge
    // port: every routing fact answers false, every request stays on the
    // direct chain — byte-identical behavior (the structural degrade).
    // The production injection (the real douyin hidden window) is T
    // U.20's, behind the real-platform PoC (§7's gate).
    #[cfg(debug_assertions)]
    let douyin_adapter = if std::env::var("LUMICATCH_MOCK_BRIDGE").ok().as_deref() == Some("1") {
        let url =
            tauri::async_runtime::block_on(crate::account::mock_bridge::start_mock_bridge_page())
                .expect("the mock bridge page serves (LUMICATCH_MOCK_BRIDGE=1)");
        std::env::set_var("LUMICATCH_BRIDGE_URL", url.as_str());
        tracing::info!(%url, "mock bridge page served (LUMICATCH_MOCK_BRIDGE=1)");
        let client = crate::account::bridge_window::BridgeWindowClient::for_app(
            handle.clone(),
            Arc::clone(&bridge_book),
        );
        let port: Arc<dyn crate::platform::douyin::bridge::PageBridge> = client.clone();
        // T U.19's H1 canary lane: the injected client is kept for the
        // debug-only `dev_bridge_canary` command (the mock lane's
        // end-to-end walk — the lazy open, the eval round-trip, the mock
        // page's record/replay — without any app flow whose prerequisites
        // would leave the mock lane; see the command's docs). The mock
        // page replays the committed fixture, so the record may quote it.
        app.manage(crate::ui::acquisition::DevBridgeCanary {
            bridge: Some(client),
            raw_body: true,
        });
        crate::platform::douyin::DouyinAdapter::new().with_bridge(Some(port))
    } else if std::env::var("LUMICATCH_LIVE_BRIDGE").ok().as_deref() == Some("1") {
        // T U.19b's live PoC lane (design §6's U-B1 gate): the **real**
        // hidden-window client over the **real** douyin page
        // (`bridge_page_url` — the design's `/user/self`, or the
        // `LUMICATCH_BRIDGE_URL` override) — for the debug-only canary
        // command only. The adapter keeps the default NoBridge port: the
        // PoC's whole surface is one canary fetch, so no app flow can
        // put platform traffic through the bridge before the gate
        // passes (T U.20's injection). Answers are platform traffic —
        // the lane's record is the redacted digest (`raw_body: false`).
        let page = crate::account::bridge_window::bridge_page_url();
        tracing::info!(
            %page,
            "live bridge PoC lane armed (LUMICATCH_LIVE_BRIDGE=1): the debug-only canary drives the real douyin hidden window; the adapter keeps the direct chain"
        );
        app.manage(crate::ui::acquisition::DevBridgeCanary {
            bridge: Some(crate::account::bridge_window::BridgeWindowClient::for_app(
                handle.clone(),
                Arc::clone(&bridge_book),
            )),
            raw_body: false,
        });
        crate::platform::douyin::DouyinAdapter::new()
    } else {
        app.manage(crate::ui::acquisition::DevBridgeCanary {
            bridge: None,
            raw_body: false,
        });
        crate::platform::douyin::DouyinAdapter::new()
    };
    #[cfg(not(debug_assertions))]
    let douyin_adapter = crate::platform::douyin::DouyinAdapter::new();
    registry.register(Box::new(douyin_adapter));
    // T 5.1 (FR-PL-02): the TikTok adapter — registered only when
    // sign_config.toml carries its [tiktok] section; a missing section
    // (an older shipped config) is a loud skip, never a brick: the
    // error is logged and TikTok links answer `unsupported_link` while
    // everything else runs unchanged (the caliber's rationale lives in
    // `platform::tiktok::register`).
    crate::platform::tiktok::register(&mut registry);
    // T 5.3 (FR-PL-02): the Kuaishou adapter — the same loud-skip
    // caliber over its [kuaishou] section (the missing-section
    // rationale lives in `platform::kuaishou::register`); the chain
    // itself sends no signature (the module's no-signing caliber).
    crate::platform::kuaishou::register(&mut registry);
    // T 5.4 (FR-PL-02): the Xiaohongshu adapter — the same loud-skip
    // caliber over its [xiaohongshu] section (the missing-section
    // rationale lives in `platform::xiaohongshu::register`); the chain's
    // metadata face is behind the sampled x-s/x-t signature wall, so the
    // capability declaration stays all-false (the stop-the-line ruling
    // lives in the module's docs).
    //
    // T 6.3 (N-1 / FR-MD-03-A5): ONE registration path for every shell —
    // both arms' construction outcome flows through
    // `platform::xiaohongshu::register_with`, whose loud-skip caliber (the
    // module docs' own: never a brick, never a silent default) is the
    // behavior both shells keep. T 6.2's split had the desktop release arm
    // constructing directly with `expect` — a missing or unreachable
    // sign_config.toml aborted the whole app before its first window —
    // while the mobile arm loud-skipped; the convergence keeps the
    // desktop debug arm only for the XHS mock-bridge lane (its port must
    // be injected at construction) and maps its error instead of
    // panicking, so a missing file logs and leaves Xiaohongshu links
    // `unsupported` while everything else runs unchanged — the caliber
    // the tiktok/kuaishou/wechat arms always had.
    //
    // The mobile arm keeps `register` (the same `register_with` with the
    // default construction): on a mobile shell `current_exe()` answers
    // the app's native-library directory, so the sign-config search (now
    // including the `_up_/` resource spelling, FR-MD-03-A5) finds nothing
    // until the device-window PoC stages the APK's
    // `assets/_up_/sign_config.toml` where the engine can read it — the
    // loud skip is the honest interim, never a startup abort.
    #[cfg(all(debug_assertions, desktop))]
    let xiaohongshu_construction: Result<
        crate::platform::xiaohongshu::XiaohongshuAdapter,
        crate::platform::douyin::sign::error::SignError,
    > = if std::env::var("LUMICATCH_XHS_MOCK_BRIDGE").ok().as_deref() == Some("1") {
        let url = crate::platform::xiaohongshu::bridge::mock::start_mock_bridge_page()
            .expect("the mock bridge page serves (LUMICATCH_XHS_MOCK_BRIDGE=1)");
        std::env::set_var("LUMICATCH_XHS_BRIDGE_URL", url.as_str());
        tracing::info!(%url, "XHS mock bridge page served (LUMICATCH_XHS_MOCK_BRIDGE=1)");
        let client =
            crate::platform::xiaohongshu::bridge::window::XhsBridgeWindow::for_app(handle.clone());
        let port: Arc<dyn crate::platform::xiaohongshu::bridge::PageBridge> = Arc::new(client);
        crate::platform::xiaohongshu::XiaohongshuAdapter::new()
            .map(|adapter| adapter.with_bridge(Some(port)))
    } else {
        crate::platform::xiaohongshu::XiaohongshuAdapter::new()
    };
    #[cfg(all(not(debug_assertions), desktop))]
    let xiaohongshu_construction = crate::platform::xiaohongshu::XiaohongshuAdapter::new();
    #[cfg(desktop)]
    crate::platform::xiaohongshu::register_with(&mut registry, xiaohongshu_construction);
    #[cfg(not(desktop))]
    crate::platform::xiaohongshu::register(&mut registry);
    // T 5.6 (FR-PL-02): the WeChat Channels (视频号) adapter — the same
    // loud-skip caliber over its [wechat] section (the missing-section
    // rationale lives in `platform::wechat::register`); the finder-preview
    // face signs nothing and its admission credential is
    // `baseReq.generalToken` (no Cookie is ever sent to
    // channels.weixin.qq.com), so the production registration carries the
    // no-lane TokenSource and answers an explicit `login_expired` before
    // any request — the seam's rationale lives in `platform::wechat::token`.
    crate::platform::wechat::register(&mut registry);
    // T 1.9's dev fixture lane (LUMICATCH_DEV_FIXTURES=1, debug builds
    // or bench-fixture feature): a second platform adapter plus a
    // loopback media server driving the real preview/download chains
    // for the L4 screenshots — the platform-plugin extension point used
    // exactly as designed.
    #[cfg(any(debug_assertions, feature = "bench-fixture"))]
    if fixture::enabled() {
        let base = tauri::async_runtime::block_on(fixture::start_media_server());
        fixture::register(&mut registry, base.clone());
        tracing::info!(%base, "dev fixture lane registered (LUMICATCH_DEV_FIXTURES=1)");
    }
    let downloader = crate::storage::download::StreamingDownloader::new(Default::default())?;

    // T 2.8's dev library seed (LUMICATCH_DEV_LIBRARY_SEED=<n>, fixture
    // lane on): deterministic browse data for the L4 screenshots. Runs
    // synchronously here on purpose — setup completes before the webview
    // loads, so the first mount's query already sees the seeded library
    // (no race for the screenshot drive). Dev/bench-only; a no-op when
    // the library already holds the requested count.
    //
    // T 3.9's dev restore seed (LUMICATCH_DEV_RESTORE_SEED=1): the J6
    // first-launch state instead — an empty library plus the old
    // machine's manifest/files/orphan at the root, staged before the
    // webview mounts so the empty browse and the welcome fork are
    // exactly what the detection sees. Same dev/bench-only lane; a
    // no-op once the library or the manifest exists.
    #[cfg(any(debug_assertions, feature = "bench-fixture"))]
    if fixture::enabled() {
        if let Ok(requested) = std::env::var("LUMICATCH_DEV_LIBRARY_SEED") {
            if let Ok(count) = requested.trim().parse::<usize>() {
                let seeder = Arc::clone(&library);
                tauri::async_runtime::block_on(async move {
                    tokio::task::spawn_blocking(move || fixture::seed_library(&seeder, count)).await
                })
                .expect("the dev seed task joins");
            }
        }
        if std::env::var("LUMICATCH_DEV_RESTORE_SEED").ok().as_deref() == Some("1") {
            fixture::seed_restore_fixture(&library);
        }
    }

    // T 2.7: the seed lane's handle on the task store — cloned before
    // the engine assembly moves the original (the seed call below sits
    // after the crash sweep). T 4.6: the scheduler reads the task
    // table through the managed state registered above — no clone here
    // (its `next_run_at` projection writes and every run it starts
    // through the engine's `spawn_run` are unchanged).
    //
    // `tasks_for_seed` is only used inside the debug-only fixture seed
    // block below; prefix with underscore so release builds do not warn.
    #[allow(unused_variables)]
    let tasks_for_seed = Arc::clone(&tasks);
    // T 3.4: the binding source's share — cloned before the engine
    // assembly moves the original.
    let tasks_for_bindings = Arc::clone(&tasks);
    let engine = Arc::new(
        crate::core::acquisition::WorkEngine::new(
            Arc::new(registry),
            Arc::new(downloader),
            library,
            Arc::new(options_source),
            tasks,
        )
        // T 3.4: the shared session slot — `init_account_state` fills
        // it with the real service once the vault opens it.
        .with_session_source(Arc::new(SharedSessionSource(session_slot))),
    );

    // T 2.3 (TSK-05): apply the persisted concurrency limit before the
    // engine becomes reachable — no run can race the first adjustment.
    // A missing key keeps the default (3); a damaged or out-of-range
    // row is tolerated the same way (the engine's own range authority
    // is the only gate; the settings UI writes validated values).
    if let Some(limit) = stored_concurrency {
        if let Err(error) = engine.set_concurrency(limit) {
            tracing::warn!(
                %error,
                "the stored concurrency limit was rejected; the default stands"
            );
        }
    }

    // T B2-01 (U16-A1 B2): apply the persisted pause before the engine
    // becomes reachable — a restart keeps the pause the user left in
    // force (重启后保持暂停: an update-restart must not unleash the
    // traffic the user paused for); the tray menu's label already
    // rendered from the same settings row, and the badge repaint below
    // paints the icon-side pause mark the moment the engine exists.
    if let Some(true) = stored_paused {
        engine.set_paused(true);
    }

    // T B2-02 (TSK-10): the battery guard, managed here (before the
    // engine becomes reachable and long before the scheduler starts) so
    // the settings command always finds the live bit, whatever the
    // scheduler's activation-gated lifetime.
    app.manage(crate::app::scheduler_lifecycle::BatteryIdleGuard::new(
        battery_protection.unwrap_or(true),
    ));

    // T 2.4 (TSK-17 崩溃恢复): the startup sweep runs *before* the engine
    // is managed — no IPC surface exists yet, so no zombie run can be
    // observed or coalesced onto (TSK-02), and no new download can race
    // the `.part` cleanup (an orphan only while no executor exists).
    // This is the one blocking call of the step, the same one-shot
    // stance as `init_config`'s synchronous open: a bounded SQLite pass
    // over the non-terminal runs plus one library-root walk. A store
    // failure aborts startup with the readable chain (the task tables
    // are unreadable); file-removal failures are logged and skipped
    // inside the sweep.
    let sweep = tauri::async_runtime::block_on(engine.recover_interrupted_state())?;
    tracing::info!(
        runs = sweep.runs_failed.len(),
        parts = sweep.parts_removed.len(),
        part_failures = sweep.part_failures,
        "startup crash-recovery sweep complete (TSK-17)"
    );

    // T 2.7's dev task-run seed (LUMICATCH_DEV_TASK_SEED=<n>, fixture
    // lane on): deterministic terminal task/run/item rows for the task
    // center's L4 screenshots and the 1000-row scroll probe. Runs
    // AFTER the sweep (the seed writes terminal rows only, but the
    // ordering keeps the sweep reading a clean pre-seed table) and
    // BEFORE the engine is managed (the first query already sees the
    // seed — no screenshot race). Dev-only; a no-op when the newest
    // run already carries the seed marker.
    //
    // T 3.8's dev schedule seed (LUMICATCH_DEV_SCHEDULE_SEED=<n>): the
    // same slot and the same reasons, plus one ordering fact of its
    // own — the seed's merged-wait task carries a wall-past
    // `next_run_at` the scheduler's startup wall scan latches, so the
    // seed must land BEFORE the scheduler starts (the scan is the
    // first evaluation pass; a seed after it would leave the past
    // projection until the next rescan tick).
    #[cfg(any(debug_assertions, feature = "bench-fixture"))]
    if fixture::enabled() {
        if let Ok(requested) = std::env::var("LUMICATCH_DEV_TASK_SEED") {
            if let Ok(count) = requested.trim().parse::<usize>() {
                let tasks = Arc::clone(&tasks_for_seed);
                tauri::async_runtime::block_on(async move {
                    tokio::task::spawn_blocking(move || fixture::seed_task_runs(&tasks, count))
                        .await
                        .expect("the dev task seed task joins")
                });
            }
        }
        if let Ok(requested) = std::env::var("LUMICATCH_DEV_SCHEDULE_SEED") {
            if let Ok(count) = requested.trim().parse::<usize>() {
                let tasks = Arc::clone(&tasks_for_seed);
                tauri::async_runtime::block_on(async move {
                    tokio::task::spawn_blocking(move || fixture::seed_schedules(&tasks, count))
                        .await
                        .expect("the dev schedule seed task joins")
                });
            }
        }
    }

    spawn_progress_forwarder(handle.clone(), Arc::clone(&engine));
    spawn_entry_forwarder(handle.clone(), Arc::clone(&engine));
    spawn_run_finished_forwarder(handle.clone(), Arc::clone(&engine));
    app.manage(engine);

    // T B2-01 (U16-A1): a persisted pause leaves the tray carrying the
    // pause mark from the very first moment the engine exists — the
    // composed badge repaint paints the mark (top-left) and names it in
    // the tooltip; the menu label already rendered from the same
    // settings row at tray creation. The repaint is the icon-side half
    // of "重启后保持暂停" being visible, not just in force.
    #[cfg(desktop)]
    if app
        .try_state::<Arc<crate::core::acquisition::WorkEngine>>()
        .is_some_and(|engine| engine.is_paused())
    {
        let badge_handle = handle.clone();
        tauri::async_runtime::spawn(async move {
            crate::app::tray_badge::repaint(&badge_handle).await;
        });
    }

    // T 3.6 (FR-SC-02/03/05) + T 3.7 (FR-SC-06): the scheduler loop —
    // Interval and Idle triggers with the TSK-03 merge, the TSK-04
    // drop, and the TSK-06 startup catch-up layer. Started *after*
    // the crash sweep and the engine assembly: the sweep has closed
    // every non-terminal run (a fresh trigger cannot coalesce onto a
    // zombie, TSK-02), and the engine is reachable for its
    // `spawn_run` calls. The clock is the real tokio/anchor pair; the
    // idle predicate is T 3.7's real judge — the 1s-cadence sampler
    // over `OsIdleSource` (Windows `GetLastInputInfo` + sysinfo CPU,
    // TSK-08) replaces T 3.6's always-true stand-in; the breaker
    // table rides along so every evaluation pass publishes 挂账 1's
    // cooldown bindings (one scheduling period per platform).
    // Managed so the T 3.8 task-edit surfaces can `kick` it for
    // FR-SC-07-A1's immediate next_run_at recompute.
    //
    // Both background spawns (`IdleJudge::start`, `Scheduler::start`)
    // call `tokio::spawn`, which needs an ambient runtime handle —
    // and the setup callback runs on the **main thread**, outside
    // tauri's runtime (only `tauri::async_runtime::*` enters it
    // there). One `block_on` wrap enters the runtime for both spawns
    // and returns immediately after (T 3.6's bare `tokio::spawn` here
    // would have panicked at app start — the same wrap fixes it).
    // T 4.6 (FR-SH-09 ACT-04): the scheduler is no longer built here.
    // Its construction and start moved to `scheduler_lifecycle`, which
    // the composition root calls only while activation is in force; the
    // start reads the task store from the managed state registered
    // above (the same registration T 4.2's notification reader uses —
    // one registration, two Shell-lane readers), so a later activation
    // can rebuild the scheduler without re-opening the database. The
    // start needs an ambient runtime handle for its spawns, hence the
    // caller's `block_on` wrap.
    // T 3.4: the task store hands back to the account wiring — the
    // real TaskAccountBindings swap needs it.
    Ok(tasks_for_bindings)
}

/// Shows the main window unless the launch came from the OS login entry
/// (T 4.4, FR-SH-07 自启后静默进托盘, rule reference FR-SH-02 静默驻留).
///
/// The window is created invisible (`tauri.conf.json`'s `visible: false`)
/// so a boot launch can stay in the tray without a flash; every other
/// launch — a double-click, a shortcut, the dev run — shows it here, the
/// same moment it became visible before the flag existed. A second launch
/// of an autostarted instance still shows the window: the single-instance
/// plugin's handler calls `show()` itself. Degrades, never fails startup:
/// a missing window or a failed show is a trace record.
fn show_main_window_unless_autostarted<R: Runtime>(app: &tauri::AppHandle<R>) {
    // T 6.2: the silent-boot predicate is a desktop fact (a mobile shell
    // has no OS login entry to launch from), so the launch-argument check
    // exists only where the autostart lane does; on mobile the window is
    // always the launch's visible surface.
    #[cfg(desktop)]
    if autostart::launched_from_autostart(std::env::args()) {
        tracing::info!(
            "the launch came from the autostart entry: the main window stays hidden (FR-SH-07)"
        );
        return;
    }
    let Some(window) = app.get_webview_window(single_instance::MAIN_WINDOW_LABEL) else {
        tracing::warn!("the main window is missing: nothing to show at startup");
        return;
    };
    if let Err(error) = window.show() {
        tracing::warn!("the main window could not be shown at startup: {error}");
    }
}

/// The T 1.9 account-login wiring: opens the account service (the
/// ciphertext store + the vault-derived cipher) and the login window's
/// close-watch signal as managed state for the login commands.
///
/// Degrades instead of failing startup (the AGENTS.md startup rule): a
/// vault failure leaves the account surface unavailable —
/// `open_login_window` answers its readable error — while the rest of
/// the app (whose M1 path never needs a login; see the phase risk
/// note) starts normally. The account database is the same
/// `lumicatch.db` file the engine wiring opened (WAL — concurrent
/// connections are the mode).
fn init_account_state(
    app: &mut tauri::App,
    tasks: Arc<crate::core::acquisition::TaskModelStore>,
    session_slot: Arc<std::sync::OnceLock<Arc<crate::account::AccountService>>>,
) -> Result<(), Box<dyn std::error::Error>> {
    let handle = app.handle();
    app.manage(crate::account::LoginWatch::default());
    let data_dir = resolve_data_dir(handle)?;
    // Option, always managed: a vault failure degrades the account
    // surface (the login command's readable error) instead of taking
    // the app down.
    let service = match crate::account::AccountService::init(&data_dir.join(ENGINE_DB_FILE_NAME)) {
        Ok(mut service) => {
            // T 3.4 (the swap T 3.1 documented): the real binding
            // source over the task table's account_id column — the
            // deletion dialog's 受影响任务 list and the unbind step go
            // live here.
            service.bindings = Arc::new(crate::core::acquisition::TaskAccountBindings::new(
                Arc::clone(&tasks),
            ));
            // T 3.1's dev fixture lane (debug builds or bench-fixture,
            // LUMICATCH_DEV_FIXTURES=1): the seeded multi-account rows
            // and the mock binding source — the accounts page's L4
            // screenshots, including the A2 dialog's affected-task
            // list. Dev/bench-only; never a shipped path. The fixture
            // binding source overrides the real one so the seeded
            // accounts (which have no bound tasks) still show the
            // dialog's example list.
            #[cfg(any(debug_assertions, feature = "bench-fixture"))]
            if fixture::enabled() {
                service.bindings = Arc::new(fixture::FixtureAccountBindings);
                if let Ok(requested) = std::env::var("LUMICATCH_DEV_ACCOUNT_SEED") {
                    if let Ok(count) = requested.trim().parse::<usize>() {
                        fixture::seed_accounts(&service, count);
                    }
                }
                // T 3.5's J7 dev lane (debug builds,
                // LUMICATCH_DEV_FIXTURES=1): fixture-platform accounts
                // whose following pulls route to the fixture adapter
                // through the real account chain — the selection
                // dialog's L4 screenshots. Dev-only; never a shipped
                // path.
                if let Ok(requested) = std::env::var("LUMICATCH_DEV_FOLLOWING_SEED") {
                    if let Ok(count) = requested.trim().parse::<usize>() {
                        fixture::seed_following_accounts(&service, count);
                    }
                }
            }
            // T 3.4: the engine's session slot — every creation gate
            // and run-start supply after this point consults the real
            // service.
            let service = Arc::new(service);
            let _ = session_slot.set(Arc::clone(&service));
            Some(service)
        }
        Err(error) => {
            tracing::error!("the account login surface is unavailable: {error}");
            None
        }
    };
    // T 3.3 (ACC-01/02): the maintenance lane rides with the service —
    // the `session_expired` forwarder relays the domain events onto
    // the Tauri event of the same name (the Shell's two reminder
    // surfaces key on it), and the daily inspection loop walks the
    // active rows through the probe seam once per period. A degraded
    // service (vault failure) starts neither: there are no accounts to
    // inspect and no events to forward.
    if let Some(service) = service.as_ref() {
        spawn_session_expired_forwarder(handle.clone(), Arc::clone(service));
        // The inspector's tokio::spawn needs an ambient runtime handle;
        // the setup callback runs on the main thread, outside tauri's
        // runtime (the scheduler's own `block_on` wrap pattern).
        tauri::async_runtime::block_on(async {
            crate::account::maintenance::start_inspector(
                Arc::clone(service),
                crate::account::maintenance::InspectorConfig::default(),
            )
        });
    }
    app.manage(service);
    // The mock login page (debug builds, LUMICATCH_MOCK_LOGIN=1): serve
    // the FR-AC-01 fixture page on loopback and point the login window
    // at it — the dev run's login verification without platform
    // traffic (see `account::mock_login`).
    #[cfg(debug_assertions)]
    if std::env::var("LUMICATCH_MOCK_LOGIN").ok().as_deref() == Some("1") {
        let url = tauri::async_runtime::block_on(crate::account::login::start_mock_login_page());
        if let Some(url) = url {
            std::env::set_var("LUMICATCH_LOGIN_URL", url.as_str());
            // T U.10 (trial feedback #4): the mock lane's user-info
            // answer — the same listener serves the mock route, so the
            // nickname resolver reads the mock nickname the way a real
            // login reads the platform's. The resolver (debug builds)
            // consults this variable at construction; every login
            // constructs its own, so the env is set once here before
            // any login window can open.
            let profile = url
                .join("aweme/v1/web/im/user/info/")
                .expect("the mock user-info route joins the mock origin");
            std::env::set_var("LUMICATCH_PROFILE_URL", profile.as_str());
            tracing::info!(%url, "mock login page served (LUMICATCH_MOCK_LOGIN=1)");
        }
    }

    // Dev-only L4 screenshot automation (LUMICATCH_DEV_SCREENSHOT=preview
    // |progress): after a short delay, navigate the main window to the
    // fixture URL that triggers the preview flow (and for `progress`,
    // the full collect — preview → start — so the in-progress row
    // appears for the screenshot).
    #[cfg(debug_assertions)]
    if let Ok(mode) = std::env::var("LUMICATCH_DEV_SCREENSHOT") {
        if mode == "preview" || mode == "progress" {
            let handle = handle.clone();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                if let Some(window) = handle.get_webview_window(single_instance::MAIN_WINDOW_LABEL)
                {
                    let current = window.url().unwrap_or_else(|_| {
                        url::Url::parse("http://localhost:1420/").expect("the fallback URL parses")
                    });
                    let mut target = current;
                    target.query_pairs_mut().clear();
                    // `preview` mode triggers preview only; `progress`
                    // triggers the full collect (preview → start).
                    let param = if mode == "progress" {
                        "collect"
                    } else {
                        "preview"
                    };
                    target
                        .query_pairs_mut()
                        .append_pair(param, "https://fixture.local/video/demo");
                    let _ = window.eval(format!(
                        "window.location.href = '{}';",
                        target.as_str().replace('\'', "\\'")
                    ));
                    tracing::info!(%mode, "dev screenshot: navigated to URL");
                }
            });
        }
    }
    Ok(())
}

/// Relays the engine's progress snapshots into `run_progress` Tauri
/// events (the feedback spec's domain event name) — the single bridge
/// between the acquisition context and the UI's event listener.
///
/// The snapshots arrive already FB-01-throttled (the downloader merges
/// byte progress to ≥100ms spacing), so the relay forwards as-is. A
/// consumer falling behind on the broadcast channel skips the missed
/// snapshots and carries on from the next (progress is cumulative);
/// only the channel's close ends the relay.
fn spawn_progress_forwarder<R: Runtime>(
    app: tauri::AppHandle<R>,
    engine: Arc<crate::core::acquisition::WorkEngine>,
) {
    tauri::async_runtime::spawn(async move {
        let mut snapshots = engine.subscribe();
        loop {
            match snapshots.recv().await {
                Ok(snapshot) => {
                    let _ = app.emit("run_progress", &snapshot);
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    });
}

/// Relays the engine's created-library-entry announcements into
/// `library_entry_created` Tauri events (the feedback spec §5 domain
/// event name; T 2.8 — Phase 1 defined no such event, so this bridge is
/// where it is born: the pipeline announces on the engine's channel at
/// the registration point, this forwarder is the single hop to the UI).
///
/// Broadcast semantics mirror the progress relay: a consumer falling
/// behind skips the missed announcements (the UI's listener re-queries
/// SQLite through the browse API on the next one, so a gap self-heals);
/// only the channel's close ends the relay. No second throttle here —
/// the events are already one-per-created-entry, and the consumer's
/// 节流批量刷新 is the batching the spec's row names.
fn spawn_entry_forwarder<R: Runtime>(
    app: tauri::AppHandle<R>,
    engine: Arc<crate::core::acquisition::WorkEngine>,
) {
    tauri::async_runtime::spawn(async move {
        let mut entries = engine.subscribe_library_entries();
        loop {
            match entries.recv().await {
                Ok(payload) => {
                    let _ = app.emit("library_entry_created", &payload);
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    });
}

/// Relays the engine's `run_finished` domain events into the Shell's
/// notification handling (T 4.2 / FR-SH-12): one task per event, running
/// [`notification::handle_run_finished`] — the tray badge update and the
/// system notification decision — off the engine's executor.
///
/// Broadcast semantics differ from the progress relay on purpose: a
/// consumer that falls behind on progress merely skips snapshots, but a
/// skipped terminal is a notification the user never gets. The channel is
/// therefore deep enough for a stall across many simultaneous terminals,
/// and a lag that still happens is logged with the number of events it
/// cost — never silent.
fn spawn_run_finished_forwarder<R: Runtime>(
    app: tauri::AppHandle<R>,
    engine: Arc<crate::core::acquisition::WorkEngine>,
) {
    tauri::async_runtime::spawn(async move {
        let mut events = engine.subscribe_run_finished();
        loop {
            match events.recv().await {
                Ok(event) => notification::dispatch::handle_run_finished(&app, event).await,
                Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                    tracing::warn!(
                        skipped,
                        "run_finished events were dropped: the notification consumer fell behind"
                    );
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    });
}

/// Relays the account context's `session_expired` domain events into
/// `session_expired` Tauri events (the domain event table §3's spelling;
/// T 3.3 / ACC-02) — the single bridge between the maintenance lane and
/// the Shell's two in-app reminder surfaces (账号页 badge + 任务行
/// marker), the same forwarder pattern `run_progress` /
/// `library_entry_created` ride.
///
/// Since T 4.2 (FR-SH-12-A2, FB-06) the bridge has a second customer: the
/// system notification. Each event is converted into the notification
/// module's own `SessionExpired` and handed to it — the conversion lives
/// here because the notification module takes no type from the account
/// context. The module sends at most one notification per event.
///
/// Broadcast semantics mirror the other relays: a consumer falling
/// behind skips the missed payloads (the surfaces re-query the account
/// rows on the next one, so a gap self-heals); only the channel's close
/// ends the relay. The payload is account_id + platform, never session
/// material (INV-ACC-01) — the domain event's own contract.
///
/// Public for the subscription-assertion suite (the `tauri::test::mock`
/// runtime drives the same bridge the app wiring starts); `init`'s
/// account step is the only production caller.
pub fn spawn_session_expired_forwarder<R: Runtime>(
    app: tauri::AppHandle<R>,
    service: Arc<crate::account::AccountService>,
) {
    tauri::async_runtime::spawn(async move {
        let mut events = service.subscribe_session_events();
        loop {
            match events.recv().await {
                Ok(payload) => {
                    let _ = app.emit("session_expired", &payload);
                    notification::session::handle_session_expired(
                        &app,
                        &notification::session::SessionExpired {
                            account_id: payload.account_id,
                            platform: payload.platform,
                        },
                    )
                    .await;
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    });
}

/// T 4.6 (FR-SH-09): the activation state as managed state.
///
/// The service is managed **unconditionally**: a data directory that
/// does not resolve or a device identifier that cannot be read still
/// yields a service (in its degraded state — the gate stays closed and
/// the settings entry says why), never an app without one. The one file
/// read goes through `tokio::fs` on the async runtime (the crash sweep's
/// `block_on` wrap pattern); the setup callback waits for it so no
/// command can observe an unloaded state. Activation can never take the
/// app down — an unreadable record reads as "not activated".
fn init_activation_state<R: Runtime>(app: &tauri::AppHandle<R>) {
    let (data_dir, device) = match resolve_data_dir(app) {
        Ok(data_dir) => (data_dir, machine_fingerprint()),
        Err(error) => {
            tracing::error!(
                %error,
                "the activation surface is degraded: the data directory did not resolve"
            );
            (
                std::path::PathBuf::new(),
                Err(FingerprintError::ReadFailed(error)),
            )
        }
    };
    if let Err(error) = device.as_ref() {
        tracing::warn!(%error, "this device's fingerprint is unavailable; activation is not possible");
    }
    let service = tauri::async_runtime::block_on(
        ActivationService::new(data_dir, build_trust_anchors(), build_scope(), device).load(),
    );
    tracing::info!(state = ?service.status().state, "activation state loaded");
    app.manage(Arc::new(service));
}

/// The engine's SQLite database file — the same file the startup
/// sequence's config step opens. `startup` owns the canonical constant
/// (private there); this mirror exists because the engine wiring opens
/// its own connections on the same file. Keep the two in sync — the
/// file name is part of the on-disk contract.
const ENGINE_DB_FILE_NAME: &str = "lumicatch.db";

/// Window-event router: close-to-tray for the main window, abort
/// detection for the login window.
///
/// * `CloseRequested` on the **login** window marks the login watch's
///   close signal immediately — before `Destroyed` fires — so the
///   detector's interruptible sleep picks it up within 50ms and exits
///   without waiting for the next poll tick. The close is allowed (no
///   `prevent_close`): the WebView2 close proceeds normally once the
///   event loop is unresponsive-free (the deadlock mitigations in
///   `detect_login` ensure it is).
/// * `Destroyed` on the **login** window is the final signal — the
///   same `mark_closed` call (idempotent: the flag is already true if
///   `CloseRequested` set it, and still needed for non-close destroys
///   like a programmatic `window.close()` from the success arm).
/// * `CloseRequested` on the **main** window is intercepted — the
///   outcome is the tray module's decision, read from the
///   `shell.close_behavior` setting at close time (FR-SH-02).
/// * Every other window (and every other event) keeps Tauri's default
///   behavior.
fn route_window_event<R: Runtime>(window: &tauri::Window<R>, event: &tauri::WindowEvent) {
    // T U.19: the hidden bridge window's lifetime signal (the LoginWatch
    // pattern): CloseRequested and Destroyed both mark the watch closed so
    // the host's liveness read flips without any event-loop round-trip
    // (the wry#583 discipline). The window is hidden — the close is
    // always programmatic (the idle closer) or app teardown.
    if window.label() == crate::account::bridge_window::BRIDGE_WINDOW_LABEL {
        if matches!(
            event,
            tauri::WindowEvent::CloseRequested { .. } | tauri::WindowEvent::Destroyed
        ) {
            window
                .app_handle()
                .state::<crate::account::bridge_window::BridgeWatch>()
                .mark_closed();
        }
        return;
    }
    if window.label() == crate::account::LOGIN_WINDOW_LABEL {
        match event {
            // Mark the watch closed the instant the close is requested
            // — before Destroyed fires — so the detector's select!
            // arm wakes and exits without waiting for the next poll
            // tick. The close itself is allowed (no prevent_close).
            tauri::WindowEvent::CloseRequested { .. } => {
                window
                    .app_handle()
                    .state::<crate::account::LoginWatch>()
                    .mark_closed();
            }
            // The window was destroyed (the close completed, or the
            // success arm called close_login_window) — the final
            // signal. Idempotent: mark_closed just sets the flag.
            tauri::WindowEvent::Destroyed => {
                window
                    .app_handle()
                    .state::<crate::account::LoginWatch>()
                    .mark_closed();
            }
            _ => {}
        }
        return;
    }
    if window.label() != single_instance::MAIN_WINDOW_LABEL {
        return;
    }
    // T 6.3 (FR-MD-03-A3): the mobile shell's lifecycle pair — tao maps
    // Android onPause→Suspended / onResume→Resumed, and the notification
    // foreground gate's mobile source reads the recorded fact (the
    // desktop shell never receives these events from its window system,
    // and its gate arm below keeps the window-focus fact it always had).
    #[cfg(not(desktop))]
    if let tauri::WindowEvent::Suspended = event {
        window
            .app_handle()
            .try_state::<lifecycle::AppLifecycle>()
            .map(|state| state.mark_suspended());
        return;
    }
    #[cfg(not(desktop))]
    if let tauri::WindowEvent::Resumed = event {
        window
            .app_handle()
            .try_state::<lifecycle::AppLifecycle>()
            .map(|state| state.mark_resumed());
        return;
    }
    // T 4.2: the user is looking at the main window — whatever the tray
    // badge counted as unseen is seen now.
    #[cfg(desktop)]
    if let tauri::WindowEvent::Focused(true) = event {
        let app = window.app_handle().clone();
        tauri::async_runtime::spawn(async move {
            tray_badge::clear(&app).await;
        });
        return;
    }
    // T 6.2 (FR-MD-02-A3): close-to-tray is a desktop behavior — the tray
    // is the window's alternative resident surface and mobile has none —
    // so the close interception (and the tray decision behind it) exists
    // only where the tray does; on mobile the system's close is the
    // app's close.
    #[cfg(desktop)]
    if let tauri::WindowEvent::CloseRequested { api, .. } = event {
        api.prevent_close();
        tray::handle_main_window_close(window);
    }
}
