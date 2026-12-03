//! Shared utilities: the `redact` log filter and other common helpers.
//!
//! `redact` is the single enforcement point for log hygiene (AGENTS.md
//! red line: no Cookie/Token plaintext in log output) — installed with
//! the logging infrastructure in T 0.5.

pub mod redact;
