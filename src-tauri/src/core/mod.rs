//! Core engine: scheduling, rate limiting, retry handling, and incremental
//! download support.
//!
//! Components are wired together in later phases; heavy work always runs
//! on tokio tasks so the UI never blocks.
//!
//! T 1.8 lands the acquisition context (`acquisition/`): the
//! single-work pipeline from a pasted link to a registered library
//! entry — the options snapshot (配置快照), the run state + progress
//! events, and the error surface behind the `errors.*` i18n keys.

pub mod acquisition;
pub mod incremental;
pub mod rate_limiter;
pub mod retry_handler;
pub mod scheduler;
