//! Error type surfaced by the douyin sign engine — the T4 facade's
//! app-side half.
//!
//! Signing failures must surface as explicit errors — never silently fall
//! back inside the sign module itself (the "web → App" dual-link fallback is
//! T 1.4's orchestration decision, which consumes these variants).
//!
//! T4's split of labor: the **algorithm** errors live in the crate
//! (`douyin_api::sign::error`, one variant — `InvalidInput`, exactly the
//! reference's own raise); the **configuration** errors (the
//! `sign_config.toml` loader's not-found/parse/missing-key family) stay
//! app-side with the loader itself ([`super::config`], the salt supplier).
//! This union type keeps the app's single `SignError` face — the facade's
//! [`From`] bridge folds the crate's algorithm errors in, so callers keep
//! one error type and one `?`.

use std::path::PathBuf;

/// Errors the douyin sign engine can raise.
///
/// Every variant renders a user-readable message; technical detail stays in
/// the `source` chain so logs can show both.
#[derive(Debug, thiserror::Error)]
pub enum SignError {
    /// `sign_config.toml` was not found in any of the searched locations.
    /// Missing salts is a hard stop: guessing defaults would silently sign
    /// with stale salts and the platform would answer 403.
    #[error(
        "sign config not found: no sign_config.toml in any of {}",
        searched_display(.searched)
    )]
    ConfigNotFound {
        /// The locations that were probed, in search order.
        searched: Vec<PathBuf>,
    },

    /// The config file exists but does not parse as TOML.
    #[error("cannot parse the sign config at {path}: {message}")]
    ConfigParse {
        /// The file that failed to parse.
        path: PathBuf,
        /// What the TOML parser rejected (source chain, see `source`).
        message: String,
    },

    /// The config parsed but a required key is missing or has the wrong type.
    #[error(
        "the sign config at {path} misses the required key {key} \
         (expected {expected}); add it or restore the shipped sign_config.toml"
    )]
    ConfigMissing {
        /// The file that parsed but is incomplete.
        path: PathBuf,
        /// The missing/wrongly-typed key, e.g. `douyin.secsdk_salt`.
        key: &'static str,
        /// The expected TOML type, e.g. `a string`.
        expected: &'static str,
    },

    /// Algorithm input is outside the domain the reference implementation
    /// accepts (e.g. a non-ASCII user agent where the reference raises).
    /// Sign inputs are caller-controlled, so this is a caller bug, not an
    /// environmental failure.
    #[error("invalid sign input: {reason}")]
    InvalidInput { reason: &'static str },
}

/// Formats a location list for the `ConfigNotFound` message.
fn searched_display(searched: &[PathBuf]) -> String {
    let joined = searched
        .iter()
        .map(|path| path.display().to_string())
        .collect::<Vec<_>>()
        .join(", ");
    format!("[{joined}]")
}

/// The facade bridge: the crate's algorithm error folds into this union
/// (the only variant the crate carries is `InvalidInput`, byte-equal in
/// shape — the conversion is a rename, never a lossy map).
impl From<douyin_api::sign::error::SignError> for SignError {
    fn from(error: douyin_api::sign::error::SignError) -> Self {
        match error {
            douyin_api::sign::error::SignError::InvalidInput { reason } => {
                SignError::InvalidInput { reason }
            }
        }
    }
}

/// Convenience alias used across the sign modules.
pub type SignResult<T> = Result<T, SignError>;
