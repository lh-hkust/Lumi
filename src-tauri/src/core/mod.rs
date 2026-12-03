//! Core engine: scheduling, rate limiting, retry handling, and incremental
//! download support.
//!
//! Components are wired together in later phases; heavy work always runs
//! on tokio tasks so the UI never blocks.

pub mod incremental;
pub mod rate_limiter;
pub mod retry_handler;
pub mod scheduler;
