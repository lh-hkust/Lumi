//! The pipeline's error surface (T 1.8): one stable, user-facing code
//! per failure, mapped one-to-one onto the `errors.<code>` i18n keys
//! (interaction spec §5 — 中文一句话说明原因 + CTA, never a raw code or
//! stack on screen).
//!
//! The pipeline consumes three error families and translates each into
//! this one enum — the acquisition context is where platform, download,
//! and library failures meet:
//!
//! * [`AdapterError`] (the anti-corruption layer) already carries
//!   standardized codes; every variant passes through with its own code
//!   and retryability — including the paid/DRM refusals the adapter
//!   raised in the metadata layer (FR-DL-11: rejected, not retryable).
//! * [`DownloadError`] (the streaming downloader) splits by cause:
//!   every-candidate-failed is the retryable `network` bucket (ERR-01),
//!   a full disk is `disk_full`, everything else terminal is
//!   `disk_error`.
//! * [`NamingError`] / [`LibraryError`] (storage) surface as
//!   `invalid_naming_template` for template rejections (the snapshot's
//!   template is user-configured) and `disk_error` for the placement
//!   and registration failures.
//!
//! `Display` lines are log-side only (English technical detail is fine
//! there and never reaches the user); user copy always comes from
//! `errors.<code()>` in the locale files, which the pipeline suite
//! pins in both languages.

use crate::platform::contract::{AdapterError, PlatformId, TargetKind};
use crate::storage::database::DbError;
use crate::storage::download::{CandidateFailure, DownloadError, IoStage};
use crate::storage::library::LibraryError;
use crate::storage::naming::NamingError;

/// Every stable code the failure surfaces can report — the authoritative
/// list the `errors.*` locale namespace is built against (a code here
/// without its key pair would render the raw key, which the parity gate
/// and the pipeline suite both check).
pub const ALL_CODES: [&str; 20] = [
    // Adapter-side (AdapterError::code, passed through).
    "network",
    "rate_limited",
    "login_expired",
    "paid_content",
    "drm_content",
    "target_not_public",
    "target_not_found",
    "unsupported_link",
    "short_link_unresolved",
    "deferred_target",
    "sign_failure",
    // Pipeline / download / storage side.
    "disk_full",
    "disk_error",
    "invalid_naming_template",
    "no_content_selected",
    "no_content_available",
    // Run control (T 2.1): the run-level cancelled terminal.
    "cancelled",
    // The account session supply's infra fault (T 3.4): a gate answer
    // failed on storage/unseal — never the login wording (ERR-04's
    // prompt would mislead). Written by the executor's run-level block
    // and `PipelineError::AccountSession`.
    "account_unavailable",
    // Batch listing guard (T 2.2's review finding, landed with T 2.3):
    // the walk exceeded the page ceiling — an adapter contract
    // violation, deliberately NOT the `network` code. Written directly
    // into `failure_code` by the listing walk, never produced by a
    // `PipelineError`; part of the locale vocabulary all the same.
    "page_limit_exceeded",
    // Crash recovery (T 2.4, TSK-17): the startup sweep's mark on runs
    // and items a crash left non-terminal (程序中断). Not produced by any
    // `PipelineError` — the recovery sweep writes it directly into the
    // `failure_code` columns — but it is part of the same vocabulary the
    // locale namespace maps, so it belongs in the authoritative list.
    "interrupted",
];

/// The single-work pipeline's failure: one stable user-facing
/// [`code`](Self::code) per failure plus the technical detail for logs.
#[derive(Debug, thiserror::Error)]
pub enum PipelineError {
    /// A platform-side failure, already standardized by the
    /// anti-corruption layer — code and retryability delegate to it.
    #[error(transparent)]
    Adapter(#[from] AdapterError),

    /// The pasted link parsed, but to a target kind this pipeline does
    /// not run (M1: the single-work pipeline only runs `single_work`;
    /// the batch kinds land with Phase 2). The link itself is legal and
    /// the platform claims it — the recognized-but-supported-later
    /// bucket, the same copy as the adapter's collection/music-page
    /// deferrals. Final: retrying the same link changes nothing.
    #[error("the {kind} target on {platform} is not a single-work download (M1 scope)")]
    UnsupportedTarget {
        /// The platform the link parsed on.
        platform: PlatformId,
        /// The target kind the link named.
        kind: TargetKind,
    },

    /// Every download candidate of a media resource failed (all
    /// per-candidate attempts attached). Retryable per ERR-01: calling
    /// the pipeline again resumes from the surviving `.part` bytes.
    #[error("every download candidate failed: {}", summarize_attempts(attempts))]
    DownloadExhausted {
        /// Per-candidate failures, in candidate order.
        attempts: Vec<CandidateFailure>,
    },

    /// The disk ran out of space mid-download (ENOSPC). The run stops
    /// for the user to free space or change the save location.
    #[error("the disk is full ({stage})")]
    DiskFull {
        /// Which local filesystem step hit the limit.
        stage: IoStage,
    },

    /// Any other terminal download/storage failure (local I/O without
    /// ENOSPC, a size disagreement, a registration failure). The
    /// `source` keeps the technical chain for the log.
    #[error(transparent)]
    Disk(#[from] DiskError),

    /// The options snapshot's naming template is invalid (FR-LB-02-A3:
    /// the naming engine rejects it with every illegal variable named).
    /// The user fixes the template and re-runs.
    #[error("the naming template is invalid: {0}")]
    InvalidNamingTemplate(#[from] crate::storage::naming::TemplateError),

    /// The snapshot selected nothing to save (every content switch
    /// off) — refused up front with a readable reason instead of a run
    /// that downloads nothing and then fails registration, which needs
    /// at least one file (INV-LIB-05).
    #[error("no content is selected to download (every content switch is off)")]
    NoContentSelected,

    /// The snapshot selected content the work does not carry (e.g. a
    /// cover for a work with no cover address, audio for an audio-less
    /// work, with the primary-media switch off) — refused with a
    /// readable reason instead of an empty download that would fail
    /// registration's minimum-one-file rule with a misleading disk
    /// error.
    #[error("the work carries none of the selected content")]
    NoContentAvailable,

    /// The run was cancelled by the user while executing (T 2.1). Not a
    /// failure in the ERR-01/02 sense: the run row is already
    /// `cancelled` (task-model §3.2), no item transition and no
    /// terminal judgment happen — this variant only unwinds the
    /// executor's future. Its code exists so the J1-style progress
    /// surface can still render a terminal row (`已取消`).
    #[error("the run was cancelled by the user")]
    Cancelled,

    /// The bound account's session is not usable (T 3.4, J3-E / A1):
    /// the **creation** hard rule refused — the persisted status is
    /// expired/aborted/logging-in (or the id is unknown), so no task
    /// is created (`绝不带着失效 Session 创建注定失败的任务`). Final;
    /// the recovery is the re-login lane, never a retry. The code
    /// matches the adapter's `LoginExpired` (one login-expired copy
    /// across both lanes).
    #[error("the bound account {account_id}'s session is not active — re-login first")]
    AccountLoginExpired {
        /// The account whose status refused the creation.
        account_id: String,
    },

    /// The session supply's infra fault (T 3.4): a store read, the
    /// unseal, or the blocking pool failed while answering the gate —
    /// not a login verdict, so it never wears the login copy. Final
    /// for the attempt that hit it.
    #[error(transparent)]
    AccountSession(#[from] crate::account::SupplyError),

    /// The account-lane target refusal (T 3.4): the requested kind is
    /// not an account-bound listing kind, or the bound account's
    /// platform has no registered adapter. Final — the input or the
    /// wiring is wrong, not the network.
    #[error("the account-lane {kind} target on {platform} is not usable")]
    AccountTargetInvalid {
        /// The platform spelling that could not be served.
        platform: String,
        /// The kind that was refused.
        kind: TargetKind,
    },
}

/// The disk-side error bucket: a terminal download or storage failure
/// that is not a full disk — local I/O, a caller/authoritative size
/// disagreement, or the library registration itself.
#[derive(Debug, thiserror::Error)]
pub enum DiskError {
    /// A terminal downloader failure (I/O, size mismatch, …) — every
    /// candidate-exhausted case splits out as
    /// [`PipelineError::DownloadExhausted`] first, so what lands here
    /// cannot be fixed by switching mirrors.
    #[error(transparent)]
    Download(#[from] DownloadError),

    /// The work's on-disk placement failed for a non-template reason
    /// (path too long for the filesystem, a work id that sanitizes to
    /// nothing, …).
    #[error(transparent)]
    Naming(#[from] NamingError),

    /// The library registration failed (SQLite or the Manifest
    /// append).
    #[error(transparent)]
    Register(#[from] LibraryError),

    /// A task-model persistence failure (T 2.1: the task/run/item
    /// rows behind the pipeline).
    #[error(transparent)]
    TaskModel(#[from] crate::core::acquisition::task::TaskModelError),

    /// Sampling the global-default settings failed (the settings read
    /// behind a run's options snapshot).
    #[error(transparent)]
    Settings(#[from] DbError),

    /// A blocking storage task did not complete (panicked or was
    /// cancelled) — surfaced as a plain disk error rather than a
    /// mystery hang.
    #[error("the blocking storage task did not complete: {0}")]
    Task(String),
}

impl PipelineError {
    /// The stable, user-visible error code — the i18n key is
    /// `errors.<code()>` (all-lowercase snake_case, per the locale
    /// README convention).
    pub fn code(&self) -> &'static str {
        match self {
            PipelineError::Adapter(err) => err.code(),
            // The recognized-but-supported-later bucket (the review's
            // minor 3): the link and the platform are fine, the kind
            // is batch scope — the same copy as the collection/music
            // page deferrals, never the "链接不支持" wording.
            PipelineError::UnsupportedTarget { .. } => "deferred_target",
            PipelineError::DownloadExhausted { .. } => "network",
            PipelineError::DiskFull { .. } => "disk_full",
            PipelineError::Disk(_) => "disk_error",
            PipelineError::InvalidNamingTemplate(_) => "invalid_naming_template",
            PipelineError::NoContentSelected => "no_content_selected",
            PipelineError::NoContentAvailable => "no_content_available",
            PipelineError::Cancelled => "cancelled",
            // The login fact (J3-E / A1): the same copy the adapter's
            // LoginExpired uses — one re-login prompt across lanes.
            PipelineError::AccountLoginExpired { .. } => "login_expired",
            // The account surface's infra fault — its own copy, never
            // the login wording (ERR-04's prompt would mislead here).
            PipelineError::AccountSession(_) => "account_unavailable",
            PipelineError::AccountTargetInvalid { .. } => "unsupported_link",
        }
    }

    /// ERR-01 grouping at the pipeline level: the adapter's own
    /// retryable classes (network / rate limited / signing / a
    /// transport-failed short link) and the every-mirror-failed
    /// download bucket are auto-retryable; everything else is final
    /// for this run.
    pub fn is_retryable(&self) -> bool {
        match self {
            PipelineError::Adapter(err) => err.is_retryable(),
            PipelineError::DownloadExhausted { .. } => true,
            _ => false,
        }
    }
}

impl From<DownloadError> for PipelineError {
    fn from(err: DownloadError) -> Self {
        match err {
            DownloadError::AllCandidatesFailed { attempts } => {
                PipelineError::DownloadExhausted { attempts }
            }
            // Rust maps the OS "no space left on device" family
            // (ENOSPC / ERROR_DISK_FULL / ERROR_HANDLE_DISK_FULL) onto
            // `StorageFull`, so the split needs no error-code sniffing.
            DownloadError::Io { stage, source }
                if source.kind() == std::io::ErrorKind::StorageFull =>
            {
                PipelineError::DiskFull { stage }
            }
            other => PipelineError::Disk(DiskError::Download(other)),
        }
    }
}

impl From<NamingError> for PipelineError {
    fn from(err: NamingError) -> Self {
        match err {
            // Template rejections are the user's configuration to fix;
            // everything else (path too long, unusable id) is a
            // placement failure — the disk bucket.
            NamingError::Template(template) => PipelineError::InvalidNamingTemplate(template),
            other => PipelineError::Disk(DiskError::Naming(other)),
        }
    }
}

impl From<DbError> for PipelineError {
    fn from(err: DbError) -> Self {
        PipelineError::Disk(DiskError::Settings(err))
    }
}

impl From<LibraryError> for PipelineError {
    fn from(err: LibraryError) -> Self {
        PipelineError::Disk(DiskError::Register(err))
    }
}

impl From<crate::core::acquisition::task::TaskModelError> for PipelineError {
    fn from(err: crate::core::acquisition::task::TaskModelError) -> Self {
        PipelineError::Disk(DiskError::TaskModel(err))
    }
}

impl From<tokio::task::JoinError> for PipelineError {
    fn from(err: tokio::task::JoinError) -> Self {
        PipelineError::Disk(DiskError::Task(err.to_string()))
    }
}

/// One line joining the per-candidate reasons (log side; mirrors the
/// downloader's own summary so the pipeline log carries it once).
fn summarize_attempts(attempts: &[CandidateFailure]) -> String {
    attempts
        .iter()
        .map(|attempt| attempt.kind.to_string())
        .collect::<Vec<_>>()
        .join("; ")
}
