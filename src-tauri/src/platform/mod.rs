//! Platform plugin layer — the only extension point of the engine.
//!
//! Adding a platform = a new [`PlatformDownloader`] implementation plus a
//! URL parser (and a signature adapter where needed), without touching the
//! core download/storage/queue logic.

pub mod douyin;
pub mod tiktok;
pub mod wechat;

/// Anti-corruption adapter that shields platform differences from the core:
/// URL parsing, API access, signing, and metadata normalization.
///
/// This is the Phase-1 contract skeleton — methods (URL resolution, work
/// metadata fetching, incremental cursors) land with the first platform
/// implementation. No behavior yet.
pub trait PlatformDownloader {}
