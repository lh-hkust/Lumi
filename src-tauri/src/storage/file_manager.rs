//! File manager: streams media files to disk in 256KB chunks under the
//! library root, with integrity checks.
//!
//! T 1.5 lands the streaming downloader as the `storage::download`
//! submodule — reqwest streaming, `Range` resume across calls and
//! candidate switches, connect/read-gap timeouts, the 20KB/s
//! throughput floor for PCDN slow nodes, FB-01-throttled byte
//! progress, and the `.part` + atomic-rename lifecycle of INV-LIB-05
//! (this layer's responsibility ends at the rename; registration into
//! SQLite and the Manifest append are T 1.7's). This module is the
//! file-manager surface of that engine — see [`storage::download`] for
//! the full design notes.
//!
//! ```text
//! candidates → stream into `<target>.part` (256KB chunked writes) →
//! verify size → atomic same-directory rename → [T 1.7]
//! ```

pub use crate::storage::download::CandidateFailure;
pub use crate::storage::download::CandidateFailureKind;
pub use crate::storage::download::DiskWriteStats;
pub use crate::storage::download::DownloadError;
pub use crate::storage::download::DownloadOutcome;
pub use crate::storage::download::DownloadRequest;
pub use crate::storage::download::DownloaderConfig;
pub use crate::storage::download::IoStage;
pub use crate::storage::download::ProgressEvent;
pub use crate::storage::download::StreamingDownloader;
