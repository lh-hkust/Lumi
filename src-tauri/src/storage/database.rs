//! SQLite storage (database): library entries, settings, and task state.
//!
//! DB access is wrapped in tokio blocking tasks so I/O never runs on the
//! render thread. Placeholder skeleton only — behavior lands from T 0.3
//! (settings storage) and Phase 1–2.
