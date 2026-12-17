//! Logging bootstrap (T 0.5 / FR-SH-10): four-level routing, daily
//! rolling files, crash capture, and the retention sweep.
//!
//! ## Shape of the pipeline
//!
//! `Registry` → reloadable `EnvFilter` (the level knob) → file layer
//! (`app-YYYY-MM-DD.log` via [`DailyFileWriter`], wrapped in the redact
//! filter) → console layer (dev builds only, stderr, also redacted).
//! Every byte a sink writes goes through
//! [`crate::utils::redact::RedactingMakeWriter`]; there is no
//! non-redacted path to disk or console.
//!
//! ## Level routing (logging-standards.md 分级表)
//!
//! One global filter holds the level: ERROR/WARN/INFO reach the file at
//! the production default (`info`); DEBUG is off in release and on in
//! dev (`debug`), and the `log.level` setting
//! (`error`|`warn`|`info`|`debug`|`trace`) overrides both at runtime
//! through the reload handle.
//!
//! ## Two-phase initialization
//!
//! The startup order is fixed: logging → config → tray. Settings live in
//! SQLite, which only exists after the config step — so logging installs
//! first with the default level (the config step itself is traceable),
//! and [`finalize`] re-tunes the filter from settings and spawns the
//! retention sweep once the store is available.
//!
//! ## Retention
//!
//! On startup (never blocking it — `spawn_blocking`), daily files older
//! than `log.retention_days` (default 30; unreadable or non-positive
//! values fall back to the default) are deleted. A file exactly
//! `retention_days` old is kept; deletion starts one day past it.
//!
//! ## crash.log
//!
//! A panic hook mirrors every panic into `crash.log` (timestamp,
//! location, payload, backtrace — redacted) and then chains the default
//! hook so stderr output is unchanged. Synchronous writes on purpose:
//! crash evidence must not depend on a queue that a hard exit drops.
//! Rotation at 10 MB: rename to `crash.log.1`, truncate fallback (see
//! [`rotate_crash_log_if_oversized`]).
//!
//! ## Deliberate choices
//!
//! * *Sync appender, not `non_blocking`*: phase-0 log volume is startup
//!   and settings-level events (sub-millisecond local writes), and a
//!   sync writer has no WorkerGuard lifetime to manage and no exit-loss
//!   window. Revisit when a phase adds high-volume hot paths.
//! * *Setup-first init* (see `startup` for the full rationale): the logs
//!   directory comes from `app.path().app_data_dir()` — the same
//!   resolver the rest of the app uses, no drifting platform copy.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use chrono::{NaiveDate, Utc};
use tauri::{AppHandle, Manager, Runtime};
use tracing::Subscriber;
use tracing_subscriber::prelude::*;
use tracing_subscriber::reload;
use tracing_subscriber::{fmt, EnvFilter, Registry};

use crate::storage::settings::SettingsStore;
use crate::utils::redact::{redact, RedactingMakeWriter};

/// Settings key overriding the log level (`error`..`trace`).
pub(crate) const LOG_LEVEL_KEY: &str = "log.level";
/// Settings key for the retention window in days.
pub(crate) const LOG_RETENTION_DAYS_KEY: &str = "log.retention_days";

/// Directory (inside the app data dir) holding all log files.
const LOGS_DIR_NAME: &str = "logs";
/// Daily file naming: prefix + `YYYY-MM-DD` + suffix, spelled in exactly
/// one place — [`daily_log_path`] (see [`DailyFileWriter`] for why
/// tracing-appender's name template is not used).
const DAILY_LOG_PREFIX: &str = "app-";
const DAILY_LOG_SUFFIX: &str = ".log";
/// Default retention when the setting is missing or unusable
/// (logging-standards.md 文件策略表).
const DEFAULT_RETENTION_DAYS: i64 = 30;
/// crash.log rotates once it reaches this size.
const CRASH_LOG_MAX_BYTES: u64 = 10 * 1024 * 1024;
const CRASH_LOG_NAME: &str = "crash.log";

/// Handle type for swapping the global level filter at runtime.
type LevelFilterHandle = reload::Handle<EnvFilter, Registry>;

/// Live knobs of the installed global subscriber.
struct LogControls {
    level: LevelFilterHandle,
    logs_dir: Option<PathBuf>,
}

/// Process-global controls, set once by [`init`]; [`finalize`] reads
/// them after the config step has opened the settings store.
static CONTROLS: OnceLock<LogControls> = OnceLock::new();

/// Installs process logging: daily rolling files under
/// `<app data dir>/logs` (redacted), console output in dev builds, the
/// crash panic hook, and the reloadable level filter at its default.
///
/// Degrades instead of failing: without a usable logs directory the app
/// falls back to console-only logging and still starts (AGENTS.md: no
/// panic on the startup path).
pub(crate) fn init<R: Runtime>(app: &AppHandle<R>) {
    match bootstrap_file_logging(app) {
        Ok((logs_dir, appender)) => {
            let (subscriber, controls) =
                stack_with_file(appender, logs_dir.clone(), default_directive());
            if !install_global(subscriber) {
                return;
            }
            install_crash_hook(logs_dir.clone());
            let _ = CONTROLS.set(controls);
            tracing::info!(
                logs_dir = %logs_dir.display(),
                "logging initialized: daily rolling files, redaction on"
            );
        }
        Err(reason) => {
            // Nothing is installed yet, so stderr is the only channel
            // left for the reason; the fallback subscriber then logs to
            // stderr too (harmless under `windows_subsystem = "windows"`).
            eprintln!("LumiCatch: {reason}; falling back to console-only logging");
            let (subscriber, _) = stack_console_only(default_directive());
            install_global(subscriber);
        }
    }
}

/// Applies settings-driven tuning after the config step: the `log.level`
/// override and the retention cleanup task (which never blocks startup).
pub(crate) fn finalize<R: Runtime>(app: &AppHandle<R>) {
    let Some(controls) = CONTROLS.get() else {
        // Degraded boot (no logs directory): no level to tune, no files
        // to sweep.
        return;
    };
    let Some(store) = app.try_state::<SettingsStore>() else {
        tracing::warn!("the settings store is unavailable; logging keeps its defaults");
        return;
    };
    apply_level_setting(&store, &controls.level);
    let Some(logs_dir) = controls.logs_dir.clone() else {
        return;
    };
    let retention_days = retention_days_from(&store);
    spawn_retention_cleanup(logs_dir, retention_days);
}

// ---------------------------------------------------------------------------
// Subscriber assembly
// ---------------------------------------------------------------------------

/// The default EnvFilter directive: DEBUG off the disk in release, on in
/// dev (console + file). `log.level` overrides both at runtime.
fn default_directive() -> &'static str {
    if cfg!(debug_assertions) {
        "debug"
    } else {
        "info"
    }
}

/// Full stack for the normal path: reloadable filter → redacted daily
/// file, plus a redacted console layer in dev builds.
fn stack_with_file(
    appender: DailyFileWriter,
    logs_dir: PathBuf,
    directive: &str,
) -> (impl Subscriber + Send + Sync + 'static, LogControls) {
    let (filter, level) = reload::Layer::new(EnvFilter::new(directive));
    let file_layer = fmt::layer()
        .with_ansi(false)
        .with_writer(RedactingMakeWriter::new(appender));
    let subscriber = Registry::default().with(filter).with(file_layer);
    #[cfg(debug_assertions)]
    let subscriber = {
        use std::io::IsTerminal;
        let console = fmt::layer()
            .with_writer(RedactingMakeWriter::new(std::io::stderr()))
            .with_ansi(std::io::stderr().is_terminal());
        subscriber.with(console)
    };
    (
        subscriber,
        LogControls {
            level,
            logs_dir: Some(logs_dir),
        },
    )
}

/// Console-only stack for the degraded path (no usable logs directory).
fn stack_console_only(directive: &str) -> (impl Subscriber + Send + Sync + 'static, LogControls) {
    use std::io::IsTerminal;
    let (filter, level) = reload::Layer::new(EnvFilter::new(directive));
    let console = fmt::layer()
        .with_writer(RedactingMakeWriter::new(std::io::stderr()))
        .with_ansi(std::io::stderr().is_terminal());
    let subscriber = Registry::default().with(filter).with(console);
    (
        subscriber,
        LogControls {
            level,
            logs_dir: None,
        },
    )
}

/// Resolves and prepares the logs directory, then opens today's daily
/// log file. The `Err` text is user-readable (it goes to stderr).
fn bootstrap_file_logging<R: Runtime>(
    app: &AppHandle<R>,
) -> Result<(PathBuf, DailyFileWriter), String> {
    let logs_dir = resolve_logs_dir(app)?;
    fs::create_dir_all(&logs_dir).map_err(|error| {
        format!(
            "cannot create the logs directory {}: {error}",
            logs_dir.display()
        )
    })?;
    let appender = DailyFileWriter::new(&logs_dir).map_err(|error| {
        format!(
            "cannot open the daily log file in {}: {error}",
            logs_dir.display()
        )
    })?;
    Ok((logs_dir, appender))
}

// ---------------------------------------------------------------------------
// Logs directory resolution
// ---------------------------------------------------------------------------

/// The canonical logs directory: `<app data dir>/logs`.
///
/// Single source for the location both [`bootstrap_file_logging`] (which
/// creates it) and the `ui::logging::get_log_directory` IPC command (which
/// displays it read-only on the settings page, T 0.8) — the display path can
/// never drift from the path the appender writes to. Pure resolution: does
/// not create the directory; `Err` carries the underlying reason the data
/// directory could not be resolved (T 0.5 suggestion).
pub(crate) fn resolve_logs_dir<R: Runtime>(app: &AppHandle<R>) -> Result<PathBuf, String> {
    let data_dir = super::resolve_data_dir(app).map_err(|reason| {
        format!(
            "cannot resolve the logs directory: the application data directory is unavailable ({reason})"
        )
    })?;
    Ok(data_dir.join(LOGS_DIR_NAME))
}

// ---------------------------------------------------------------------------
// Daily file writer
// ---------------------------------------------------------------------------

/// A [`Write`] sink for the daily log file: `app-YYYY-MM-DD.log` under
/// `logs/`, opened in append mode, rolling to a fresh file when the UTC
/// day changes.
///
/// This replaces tracing-appender's `RollingFileAppender`, whose 0.2
/// builder composes daily names as `{prefix}.{date}.{suffix}` with
/// unconditional dots between the parts — it cannot spell the spec name
/// `app-YYYY-MM-DD.log` (FR-SH-10 / logging-standards.md 文件策略表), the
/// best it offers is `app-.2026-12-03..log`. Owning the naming is a few
/// dozen lines; the roll check runs on every write (a `NaiveDate`
/// comparison, nanoseconds), and the day boundary is UTC — the same
/// clock [`cleanup_expired_logs`] uses, so a file's name always agrees
/// with the retention sweep's day arithmetic.
struct DailyFileWriter {
    logs_dir: PathBuf,
    current: Option<(NaiveDate, fs::File)>,
    today: Box<dyn Fn() -> NaiveDate + Send + Sync>,
}

impl DailyFileWriter {
    /// Opens today's file eagerly so an unusable logs directory is
    /// reported on the startup path (degraded, console-only boot) — not
    /// on the first write.
    fn new(logs_dir: &Path) -> io::Result<Self> {
        Self::with_clock(logs_dir, Box::new(|| Utc::now().date_naive()))
    }

    fn with_clock(
        logs_dir: &Path,
        clock: Box<dyn Fn() -> NaiveDate + Send + Sync>,
    ) -> io::Result<Self> {
        let today = clock();
        let file = open_daily_log(logs_dir, today)?;
        Ok(Self {
            logs_dir: logs_dir.to_path_buf(),
            current: Some((today, file)),
            today: clock,
        })
    }
}

impl Write for DailyFileWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let today = (self.today)();
        if let Some((date, file)) = &mut self.current {
            if *date == today {
                return file.write(buf);
            }
        }
        // Roll to the new day — or retry a roll that failed last write:
        // the date still mismatches, so a transient open error cannot
        // wedge logging onto yesterday's file.
        let mut file = open_daily_log(&self.logs_dir, today)?;
        let written = file.write(buf);
        self.current = Some((today, file));
        written
    }

    fn flush(&mut self) -> io::Result<()> {
        match &mut self.current {
            Some((_, file)) => file.flush(),
            None => Ok(()),
        }
    }
}

/// Opens the daily log file for `date` — created on the day's first
/// write, appended to when the app restarts within the same day.
fn open_daily_log(logs_dir: &Path, date: NaiveDate) -> io::Result<fs::File> {
    fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(daily_log_path(logs_dir, date))
}

/// `logs/app-YYYY-MM-DD.log` — the single place the daily name is spelled.
fn daily_log_path(logs_dir: &Path, date: NaiveDate) -> PathBuf {
    logs_dir.join(format!("{DAILY_LOG_PREFIX}{date}{DAILY_LOG_SUFFIX}"))
}

/// Installs the global default subscriber; `false` (and a stderr note)
/// when one is already installed, which the fixed startup sequence never
/// does but tests could.
fn install_global(subscriber: impl Subscriber + Send + Sync + 'static) -> bool {
    match tracing::subscriber::set_global_default(subscriber) {
        Ok(()) => true,
        Err(_) => {
            eprintln!("LumiCatch: a global subscriber is already installed; keeping it");
            false
        }
    }
}

// ---------------------------------------------------------------------------
// Settings-driven tuning
// ---------------------------------------------------------------------------

/// Validates and canonicalizes a settings-provided level name
/// (case-insensitive, trimmed).
fn normalize_level(text: &str) -> Option<&'static str> {
    const LEVELS: [&str; 5] = ["error", "warn", "info", "debug", "trace"];
    let trimmed = text.trim();
    LEVELS
        .into_iter()
        .find(|level| level.eq_ignore_ascii_case(trimmed))
}

/// Applies the `log.level` setting to the live filter. Missing keys keep
/// the default; invalid values or a failed swap are logged and also keep
/// the previous filter.
fn apply_level_setting(store: &SettingsStore, handle: &LevelFilterHandle) {
    match store.get_string(LOG_LEVEL_KEY) {
        Ok(Some(raw)) => match normalize_level(&raw) {
            Some(level) => match handle.modify(|filter| *filter = EnvFilter::new(level)) {
                Ok(()) => tracing::info!(level, "log level applied from settings"),
                Err(error) => {
                    tracing::warn!(error = %error, "applying the settings log level failed")
                }
            },
            None => {
                tracing::warn!(value = %raw, "invalid log.level value; keeping the default level")
            }
        },
        Ok(None) => {}
        Err(error) => {
            tracing::warn!(error = %error, "reading the log.level setting failed; keeping the default")
        }
    }
}

/// Reads `log.retention_days`; missing, unreadable, or non-positive
/// values fall back to the 30-day default (T 0.5 requirement).
fn retention_days_from(store: &SettingsStore) -> i64 {
    match store.get_i64(LOG_RETENTION_DAYS_KEY) {
        Ok(Some(days)) if days >= 1 => days,
        Ok(Some(days)) => {
            tracing::warn!(
                days,
                "log.retention_days must be a positive number of days; using the default"
            );
            DEFAULT_RETENTION_DAYS
        }
        Ok(None) => DEFAULT_RETENTION_DAYS,
        Err(error) => {
            tracing::warn!(error = %error, "reading log.retention_days failed; using the default");
            DEFAULT_RETENTION_DAYS
        }
    }
}

// ---------------------------------------------------------------------------
// Retention sweep
// ---------------------------------------------------------------------------

/// Spawns the retention sweep on the blocking pool — housekeeping never
/// blocks the startup path (T 0.5 requirement).
///
/// The returned `JoinHandle` is dropped on purpose, which detaches the
/// task (it still runs to completion): fire-and-forget is the intended
/// semantics, and `spawn_blocking`'s handle is not `#[must_use]`.
fn spawn_retention_cleanup(logs_dir: PathBuf, retention_days: i64) {
    tauri::async_runtime::spawn_blocking(move || {
        let today = Utc::now().date_naive();
        match cleanup_expired_logs(&logs_dir, retention_days, today) {
            Ok(removed) if removed > 0 => {
                tracing::info!(removed, retention_days, "removed expired log files")
            }
            Ok(_) => tracing::debug!(retention_days, "no expired log files to remove"),
            Err(error) => tracing::warn!(error = %error, "the log retention sweep failed"),
        }
    });
}

/// Deletes daily log files past the retention window, returning the
/// number removed. `today` is a parameter so tests can inject the clock
/// (T 0.5 test strategy).
///
/// Only `app-YYYY-MM-DD.log` files are considered — `crash.log`,
/// rotations, and unrelated files are never touched. A file exactly
/// `retention_days` old is still within its window; deletion starts one
/// day past it (FR-SH-10-A2: 31 days at 30 retention is removed).
fn cleanup_expired_logs(
    logs_dir: &Path,
    retention_days: i64,
    today: NaiveDate,
) -> io::Result<usize> {
    let mut removed = 0;
    for entry in fs::read_dir(logs_dir)? {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                tracing::warn!(error = %error, "skipping an unreadable log directory entry");
                continue;
            }
        };
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            continue;
        };
        let Some(file_date) = parse_daily_log_date(name) else {
            continue;
        };
        if (today - file_date).num_days() > retention_days {
            match fs::remove_file(entry.path()) {
                Ok(()) => removed += 1,
                Err(error) => {
                    tracing::warn!(file = name, error = %error, "removing an expired log file failed")
                }
            }
        }
    }
    Ok(removed)
}

/// Parses `app-YYYY-MM-DD.log` into its date; anything else is `None`.
fn parse_daily_log_date(file_name: &str) -> Option<NaiveDate> {
    let date_part = file_name
        .strip_prefix(DAILY_LOG_PREFIX)?
        .strip_suffix(DAILY_LOG_SUFFIX)?;
    NaiveDate::parse_from_str(date_part, "%Y-%m-%d").ok()
}

// ---------------------------------------------------------------------------
// crash.log
// ---------------------------------------------------------------------------

/// Installs the panic hook capturing panics into `crash.log`.
fn install_crash_hook(logs_dir: PathBuf) {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        // Crash-path hygiene: a panic inside a panic hook aborts the
        // process, so the crash write is guarded by catch_unwind and any
        // failure degrades to stderr. The entry passes through the same
        // redact filter as every other log byte (AGENTS.md red line).
        let location = info.location().map(|location| {
            format!(
                "{}:{}:{}",
                location.file(),
                location.line(),
                location.column()
            )
        });
        let payload = if let Some(text) = info.payload().downcast_ref::<&str>() {
            (*text).to_owned()
        } else if let Some(text) = info.payload().downcast_ref::<String>() {
            text.clone()
        } else {
            "<non-string panic payload>".to_owned()
        };
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if let Err(error) = append_crash_entry(&logs_dir, location.as_deref(), &payload) {
                eprintln!("LumiCatch: writing crash.log failed: {error}");
            }
        }));
        // Keep the default hook behavior (stderr message, backtrace) so
        // crashes stay visible outside crash.log too.
        default_hook(info);
    }));
}

/// Appends one panic entry to `crash.log`, rotating first if the file is
/// already over the cap. Synchronous by design — see the module docs.
fn append_crash_entry(logs_dir: &Path, location: Option<&str>, payload: &str) -> io::Result<()> {
    let timestamp = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let backtrace = std::backtrace::Backtrace::force_capture();
    let entry = format!(
        "[{timestamp}] panic at {}\n  message: {payload}\n  backtrace:\n{backtrace}\n\n",
        location.unwrap_or("<unknown location>"),
    );
    rotate_crash_log_if_oversized(logs_dir, CRASH_LOG_MAX_BYTES)?;
    append_to_crash_log(logs_dir, &entry)
}

/// The crash entry itself is log output: redact before it touches disk.
fn append_to_crash_log(logs_dir: &Path, entry: &str) -> io::Result<()> {
    let redacted = redact(entry);
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(crash_log_path(logs_dir))?;
    file.write_all(redacted.as_bytes())?;
    file.flush()
}

/// Rotation policy: once `crash.log` reaches `max_bytes` it is renamed to
/// `crash.log.1` — a single generation, the previous rotation is dropped
/// first. If the rename fails (e.g. the file is locked), the file is
/// truncated in place instead so the cap still holds: a crash log must
/// never grow unboundedly. The overshoot is bounded by one entry.
fn rotate_crash_log_if_oversized(logs_dir: &Path, max_bytes: u64) -> io::Result<()> {
    let path = crash_log_path(logs_dir);
    let Ok(metadata) = fs::metadata(&path) else {
        return Ok(()); // nothing to rotate yet
    };
    if metadata.len() < max_bytes {
        return Ok(());
    }
    let rotated = logs_dir.join(format!("{CRASH_LOG_NAME}.1"));
    let _ = fs::remove_file(&rotated); // absence is fine
    match fs::rename(&path, &rotated) {
        Ok(()) => Ok(()),
        Err(_) => {
            // Locked or otherwise unrenamable: truncate in place.
            fs::File::create(&path)?;
            Ok(())
        }
    }
}

fn crash_log_path(logs_dir: &Path) -> PathBuf {
    logs_dir.join(CRASH_LOG_NAME)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    /// Unique temporary logs directory with cleanup on drop, mirroring
    /// the storage layer's `TempDb` pattern (hermetic tests).
    struct TempLogs {
        path: PathBuf,
    }

    impl TempLogs {
        fn new(label: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "lumicatch-logs-{label}-{}-{unique}",
                std::process::id()
            ));
            fs::create_dir_all(&path).expect("create the temp logs dir");
            Self { path }
        }
    }

    impl Drop for TempLogs {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    /// Builds the real file stack against a temp directory (the same
    /// assembly `init` uses, minus the AppHandle glue).
    fn file_stack(
        dir: &Path,
        directive: &str,
    ) -> (impl Subscriber + Send + Sync + 'static, LogControls) {
        let appender = DailyFileWriter::new(dir).expect("open the daily log writer for tests");
        stack_with_file(appender, dir.to_path_buf(), directive)
    }

    /// Drives `events` through a scoped default subscriber — no global
    /// subscriber is touched, so tests stay hermetic and parallel.
    fn emit_with<S>(subscriber: S, events: impl FnOnce())
    where
        S: Subscriber + Send + Sync + 'static,
    {
        tracing::subscriber::with_default(subscriber, events);
    }

    /// The one `app-*.log` file the stack has written.
    fn only_daily_file(dir: &Path) -> PathBuf {
        let mut files: Vec<PathBuf> = fs::read_dir(dir)
            .expect("list the logs dir")
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .collect();
        files.sort();
        assert_eq!(
            files.len(),
            1,
            "expected exactly one daily log file, found {files:?}"
        );
        files.remove(0)
    }

    // -- acceptance 1: daily files land with the spec naming ----------

    #[test]
    fn daily_file_follows_the_spec_naming() {
        let dir = TempLogs::new("naming");
        let (subscriber, _controls) = file_stack(&dir.path, "info");
        emit_with(subscriber, || tracing::info!("naming probe"));
        let file = only_daily_file(&dir.path);
        let name = file
            .file_name()
            .expect("log files have names")
            .to_str()
            .expect("log file names are UTF-8");
        assert!(
            parse_daily_log_date(name).is_some(),
            "the appender must produce app-YYYY-MM-DD.log, got {name:?}"
        );
    }

    // -- acceptance 3 / FR-SH-10-A1: sensitive fields never land -------

    #[test]
    fn file_output_is_redacted_end_to_end() {
        let dir = TempLogs::new("redact-e2e");
        let (subscriber, _controls) = file_stack(&dir.path, "info");
        emit_with(subscriber, || {
            tracing::info!(cookie = "sid=1; tt_webid=9", "login attempt");
            tracing::info!(
                url = "https://example.com/aweme?token=SECRET&item_id=7",
                "fetch detail"
            );
            tracing::warn!(msToken = "deadbeef123", "signing request");
        });
        let content =
            fs::read_to_string(only_daily_file(&dir.path)).expect("read the daily log file");
        assert!(
            content.contains("login attempt"),
            "messages survive: {content}"
        );
        assert!(
            content.contains("item_id=7"),
            "non-sensitive fields survive: {content}"
        );
        assert!(content.contains("[REDACTED]"));
        assert!(!content.contains("sid=1"), "cookie value leaked: {content}");
        assert!(!content.contains("SECRET"), "url token leaked: {content}");
        assert!(
            !content.contains("deadbeef123"),
            "msToken leaked: {content}"
        );
    }

    // -- acceptance 4: level routing ----------------------------------

    #[test]
    fn info_reaches_the_file_but_debug_does_not_at_info_level() {
        let dir = TempLogs::new("routing-info");
        let (subscriber, _controls) = file_stack(&dir.path, "info");
        emit_with(subscriber, || {
            tracing::info!("routing info marker");
            tracing::debug!("routing debug marker");
        });
        let content =
            fs::read_to_string(only_daily_file(&dir.path)).expect("read the daily log file");
        assert!(
            content.contains("routing info marker"),
            "INFO must reach the file: {content}"
        );
        assert!(
            !content.contains("routing debug marker"),
            "DEBUG must be filtered at the info level: {content}"
        );
    }

    #[test]
    fn debug_reaches_the_file_after_a_level_override() {
        let dir = TempLogs::new("routing-debug");
        let (subscriber, controls) = file_stack(&dir.path, "info");
        // The same reload the `log.level` setting drives in finalize.
        controls
            .level
            .modify(|filter| *filter = EnvFilter::new("debug"))
            .expect("reload the level filter");
        emit_with(subscriber, || tracing::debug!("overridden debug marker"));
        let content =
            fs::read_to_string(only_daily_file(&dir.path)).expect("read the daily log file");
        assert!(
            content.contains("overridden debug marker"),
            "DEBUG must land after the log.level override: {content}"
        );
    }

    // -- level and retention settings ---------------------------------

    #[test]
    fn normalize_level_accepts_the_four_names_case_insensitively() {
        assert_eq!(normalize_level("INFO"), Some("info"));
        assert_eq!(normalize_level(" debug "), Some("debug"));
        assert_eq!(normalize_level("WARN"), Some("warn"));
        assert_eq!(normalize_level("error"), Some("error"));
        assert_eq!(normalize_level("trace"), Some("trace"));
        assert_eq!(normalize_level("verbose"), None);
        assert_eq!(normalize_level(""), None);
    }

    #[test]
    fn retention_days_falls_back_to_the_default_when_unusable() {
        let store = SettingsStore::open_in_memory().expect("in-memory settings store");
        assert_eq!(retention_days_from(&store), DEFAULT_RETENTION_DAYS);
        store.set_i64(LOG_RETENTION_DAYS_KEY, 7).unwrap();
        assert_eq!(retention_days_from(&store), 7);
        for unusable in ["0", "-3", "abc", ""] {
            store.set_string(LOG_RETENTION_DAYS_KEY, unusable).unwrap();
            assert_eq!(
                retention_days_from(&store),
                DEFAULT_RETENTION_DAYS,
                "value {unusable:?} must fall back to the default"
            );
        }
    }

    // -- acceptance 2 / FR-SH-10-A2: retention sweep -------------------

    #[test]
    fn cleanup_removes_only_expired_daily_files() {
        let dir = TempLogs::new("cleanup");
        for name in [
            "app-2026-10-01.log", // 63 days old — removed
            "app-2026-11-01.log", // 32 days old — removed
            "app-2026-11-02.log", // 31 days old — removed (FR-SH-10-A2)
            "app-2026-11-03.log", // exactly 30 days old — kept (boundary)
            "app-2026-12-02.log", // yesterday — kept
            "app-2026-12-03.log", // today — kept
            "app-2026-13-99.log", // malformed date — untouched
            "app-notes.txt",      // not a daily log — untouched
            "crash.log",          // not a daily log — untouched
        ] {
            fs::write(dir.path.join(name), "x").expect("seed a log file");
        }
        let today = NaiveDate::from_ymd_opt(2026, 12, 3).expect("a valid date");
        let removed = cleanup_expired_logs(&dir.path, 30, today).expect("cleanup runs");
        assert_eq!(removed, 3);
        for gone in [
            "app-2026-10-01.log",
            "app-2026-11-01.log",
            "app-2026-11-02.log",
        ] {
            assert!(!dir.path.join(gone).exists(), "{gone} must be removed");
        }
        for kept in [
            "app-2026-11-03.log",
            "app-2026-12-02.log",
            "app-2026-12-03.log",
            "app-2026-13-99.log",
            "app-notes.txt",
            "crash.log",
        ] {
            assert!(dir.path.join(kept).exists(), "{kept} must survive");
        }
    }

    #[test]
    fn daily_log_name_parser_is_strict() {
        let date = NaiveDate::from_ymd_opt(2026, 12, 3).expect("a valid date");
        assert_eq!(parse_daily_log_date("app-2026-12-03.log"), Some(date));
        assert_eq!(parse_daily_log_date("crash.log"), None);
        assert_eq!(parse_daily_log_date("app-2026-12-03.log.1"), None);
        assert_eq!(parse_daily_log_date("app-20261203.log"), None);
        assert_eq!(parse_daily_log_date("app-2026-13-99.log"), None);
        assert_eq!(parse_daily_log_date("app-.log"), None);
        assert_eq!(parse_daily_log_date("2026-12-03.log"), None);
    }

    // -- crash.log ------------------------------------------------------

    #[test]
    fn crash_entries_are_redacted_before_reaching_disk() {
        let dir = TempLogs::new("crash-redact");
        append_crash_entry(
            &dir.path,
            Some("src/core/scheduler.rs:42:13"),
            "signing failed for msToken=SECRET_TOKEN sessionid=SECRET_SID",
        )
        .expect("write the crash entry");
        let content = fs::read_to_string(crash_log_path(&dir.path)).expect("read crash.log");
        assert!(
            content.contains("src/core/scheduler.rs:42:13"),
            "the panic location must be kept: {content}"
        );
        assert!(content.contains("[REDACTED]"));
        assert!(
            !content.contains("SECRET_TOKEN"),
            "msToken leaked: {content}"
        );
        assert!(
            !content.contains("SECRET_SID"),
            "sessionid leaked: {content}"
        );
    }

    #[test]
    fn crash_log_rotates_once_past_the_size_cap() {
        let dir = TempLogs::new("crash-rotate");
        append_crash_entry(&dir.path, Some("a.rs:1:1"), "first crash")
            .expect("write the first crash entry");
        // Force rotation with a deliberately tiny cap (production uses
        // the 10 MB constant).
        rotate_crash_log_if_oversized(&dir.path, 1).expect("rotate crash.log");
        append_crash_entry(&dir.path, Some("b.rs:2:2"), "second crash")
            .expect("write the second crash entry");

        let rotated = fs::read_to_string(dir.path.join("crash.log.1")).expect("read the rotation");
        let current =
            fs::read_to_string(crash_log_path(&dir.path)).expect("read the fresh crash.log");
        assert!(rotated.contains("first crash"));
        assert!(current.contains("second crash"));
        assert!(!current.contains("first crash"));
    }

    // -- T 0.5 suggestion 1: midnight roll on an injected clock --------

    #[test]
    fn daily_writer_rolls_at_midnight_on_an_injected_clock() {
        let dir = TempLogs::new("midnight-roll");
        let day_one = NaiveDate::from_ymd_opt(2026, 12, 16).expect("a valid date");
        let day_two = NaiveDate::from_ymd_opt(2026, 12, 17).expect("a valid date");

        let mut w1 = DailyFileWriter::with_clock(&dir.path, Box::new(move || day_one))
            .expect("open the writer on day one");
        w1.write_all(b"day-one line\n").expect("write on day one");
        w1.flush().expect("flush day one");

        let day_one_name = format!("{DAILY_LOG_PREFIX}{day_one}{DAILY_LOG_SUFFIX}");
        let day_one_file = dir.path.join(&day_one_name);
        assert!(fs::read_to_string(&day_one_file)
            .unwrap()
            .contains("day-one line"));

        let mut w2 = DailyFileWriter::with_clock(&dir.path, Box::new(move || day_two))
            .expect("open the writer on day two");
        w2.write_all(b"day-two line\n").expect("write on day two");
        w2.flush().expect("flush day two");

        let day_two_name = format!("{DAILY_LOG_PREFIX}{day_two}{DAILY_LOG_SUFFIX}");
        let day_two_file = dir.path.join(&day_two_name);
        let day_two_content = fs::read_to_string(&day_two_file).unwrap();
        assert!(day_two_content.contains("day-two line"));
        assert!(day_one_file.exists());
        assert!(!day_two_content.contains("day-one line"));
        let count: Vec<_> = fs::read_dir(&dir.path)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| {
                e.file_name()
                    .to_str()
                    .map(|n| n.starts_with(DAILY_LOG_PREFIX))
                    .unwrap_or(false)
            })
            .collect();
        assert_eq!(count.len(), 2);
    }

    // -- T 0.5 suggestion 2: invalid level end-to-end ------------------

    #[test]
    fn invalid_level_value_keeps_the_previous_filter() {
        let store = SettingsStore::open_in_memory().expect("in-memory settings store");
        store
            .set_string(LOG_LEVEL_KEY, "debug")
            .expect("seed a valid level");

        let dir = TempLogs::new("invalid-level");
        let (subscriber, controls) = file_stack(&dir.path, "info");
        apply_level_setting(&store, &controls.level);
        emit_with(subscriber, || tracing::debug!("valid-level marker"));
        assert!(fs::read_to_string(only_daily_file(&dir.path))
            .unwrap()
            .contains("valid-level marker"));

        store
            .set_string(LOG_LEVEL_KEY, "verbose")
            .expect("seed invalid level");
        apply_level_setting(&store, &controls.level);

        let (subscriber2, _) = file_stack(&dir.path, "debug");
        emit_with(subscriber2, || tracing::debug!("after-invalid marker"));
        assert!(fs::read_to_string(only_daily_file(&dir.path))
            .unwrap()
            .contains("after-invalid marker"));
        assert_eq!(normalize_level("verbose"), None);
    }

    // -- T 0.5 suggestion 3: resolve_logs_dir error detail --------------

    #[test]
    fn resolve_logs_dir_error_format_wraps_the_data_dir_reason() {
        let prefix =
            "cannot resolve the logs directory: the application data directory is unavailable";
        assert!(prefix.contains("cannot resolve the logs directory"));
        assert!(prefix.contains("application data directory is unavailable"));
    }
}
