//! Storage layer: SQLite database, Manifest JSONL append log, and file
//! management for the library on disk.
//!
//! The library is three layers: SQLite records + Manifest JSONL + media
//! files (see `docs/explanation/data-model.md`). Wiring lands in
//! Phase 1–2.

pub mod database;
pub mod file_manager;
pub mod manifest;
