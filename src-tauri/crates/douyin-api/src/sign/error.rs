//! Error type surfaced by the sign engine.
//!
//! The crate's sign modules are pure algorithms with caller-injected salts —
//! the config-not-found / config-parse / config-missing variants of the
//! application-side sign error live with the application's config loader
//! (`sign_config.toml` loading stays app-side per the crate boundary). What
//! remains here is the one failure the algorithms themselves can raise:
//! input outside the domain the reference implementation accepts. Sign
//! failures must surface as explicit errors — never a silent fallback
//! inside the sign module itself (the “a_bogus failed → X-Bogus retry”
//! fallback is the client's orchestration decision, mirroring the
//! reference's own layering).

/// Errors the sign algorithms can raise.
#[derive(Debug, thiserror::Error)]
pub enum SignError {
    /// Algorithm input is outside the domain the reference implementation
    /// accepts (e.g. a non-ASCII user agent where the reference raises).
    /// Sign inputs are caller-controlled, so this is a caller bug, not an
    /// environmental failure.
    #[error("invalid sign input: {reason}")]
    InvalidInput { reason: &'static str },
}

/// Convenience alias used across the sign modules.
pub type SignResult<T> = Result<T, SignError>;
