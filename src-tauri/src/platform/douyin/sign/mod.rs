//! Douyin sign engine (Rust native) — the T4 convergence facade.
//!
//! The sign algorithms moved into the `douyin-api` crate (T2's
//! verbatim migration; `douyin_api::sign`, the same algorithms the
//! crate's own client signs with). This module is the app-side
//! **facade**: a thin re-export of the crate's algorithm modules, so
//! every existing `super::sign::…` / `platform::douyin::sign::…` path
//! keeps resolving (the callers' diff surface is zero), plus the two
//! pieces that stay app-side:
//!
//! - [`config`] — the `sign_config.toml` loader, the salt supplier
//!   that feeds the crate's constructor-injected salts (the salt
//!   supply is application configuration, never the crate's own; the
//!   crate stays pure-algorithm);
//! - [`error`] — the app's `SignError` union (the configuration
//!   family plus the crate's algorithm family, folded in by a
//!   `From` bridge), so callers keep one error face.
//!
//! | Algorithm | Purpose | Crate module |
//! |-----------|---------|--------|
//! | websign | Argus gate (`x-secsdk-web-signature`) | [`websign`] |
//! | X-Bogus | web API request signing | [`xbogus`] |
//! | X-Gorgon (0404) | App API request signing | [`xgorgon`] |
//! | a_bogus | replacement web signature | [`abogus`] |
//! | msToken | fallback token composition (plus the crate's manager) | [`ms_token`] |
//!
//! Byte-exact parity with the Python original is pinned by golden
//! fixtures on both sides: the crate's own suite
//! (`crates/douyin-api/tests/sign_golden.rs`, the fixtures migrated
//! with the algorithms) and the app-side `tests/sign_golden.rs`, which
//! runs the **same fixture tables through this facade** — the
//! convergence's zero-drift evidence: the app's consumed surface
//! produces byte-exact outputs through the crate's implementation.
//!
//! Salts and platform parameters live in `sign_config.toml` at the
//! repository root ([`config::SignConfig::load_default`]) — changing a
//! salt is a config edit, never a recompile. Failures surface as
//! explicit [`SignError`] values; the "sign failed → fall back to the
//! App-API link" orchestration belongs to the douyin adapter (T 1.4),
//! which consumes these errors.

pub mod config;
pub mod error;

pub use douyin_api::sign::{abogus, ms_token, websign, xbogus, xgorgon};

pub use error::{SignError, SignResult};
