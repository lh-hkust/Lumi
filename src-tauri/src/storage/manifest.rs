//! Manifest JSONL: the append-only portable projection of the library
//! (T 1.7 / FR-LB-03), used for uninstall/reinstall recovery.
//!
//! # Position in the three-layer model (库与账号模型 §1.3)
//!
//! ```text
//! disk files (content truth) ←register— SQLite (index truth)
//!                                          ←project— Manifest (this file)
//! ```
//!
//! The Manifest is **not** truth — it is a projection of SQLite + disk:
//! SQLite is the index truth, disk is the content truth, and a damaged
//! Manifest is rebuilt from them ([`Manifest::rebuild`], FR-LB-03-A3).
//! Consistency runs in one direction only: every registration appends
//! its line here after the SQLite commit (INV-LIB-05), so a Manifest
//! line always implies a committed library entry, never the other way
//! around. An entry whose line was lost to a crash between the two
//! steps is recovered by `rebuild_manifest`, not by re-registering
//! (`register_work` reports `Skipped` and writes nothing).
//!
//! # Line format (INV-LIB-03: one JSON object per work, one line)
//!
//! Aligned with `docs/explanation/data-model.md` §“Manifest JSONL 格式”
//! byte for byte, with the platform-agnostic vocabulary of the T 1.1
//! adapter contract: the doc example still spells the work id key
//! `aweme_id` (douyin-flavored); the T 1.1 contract names the same
//! concept `work_id`, so the line format maps **`aweme_id` → `work_id`**
//! and every other field keeps the documented name and shape — `date`,
//! `platform`, `author_name`, `author_id`, `desc`, `media_type`, `tags`,
//! `file_names`, `file_paths`, `publish_timestamp`, `recorded_at`.
//!
//! Lines are UTF-8, compact JSON (no interior newlines — `serde_json`
//! escapes control characters, so even a multiline `desc` stays one
//! line), terminated by one `\n`. `tags` is always `[]` in M1 — the
//! field exists to keep the line format forward-compatible (platform
//! hashtags / user tags arrive in later phases); `tags` therefore
//! deserializes with a default so a hand-trimmed line still parses.
//!
//! # Append-only discipline and the torn-tail defense
//!
//! INV-LIB-03: history lines are only ever appended — never rewritten,
//! never deleted. The one sanctioned exception is [`Manifest::rebuild`],
//! the explicit recovery verb the invariant itself defines (“损坏的
//! Manifest 可由 SQLite + 磁盘重建”): it regenerates *every* committed
//! entry's line, so no registered work loses its line (what it can drop
//! is exactly crash debris — a torn tail — and lines of entries that
//! were deleted from SQLite, which is the M4 cleanup semantics: those
//! must not rebuild, they simply never do).
//!
//! A crash mid-append can still tear the *last* line (no half-written
//! line can be prevented on power loss). The append side defends
//! instead ([`Manifest::append`]): when the file does not end in `\n`,
//! the next append first writes one `\n` to terminate the fragment,
//! then the new line — so a torn fragment never merges with the next
//! line, history bytes are only ever extended, and the fragment itself
//! remains as a permanently invalid line that future imports skip and
//! the next `rebuild` sweeps away.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// File name of the Manifest inside the library root (data-model.md:
/// `{library_root}/manifest.jsonl`).
pub const MANIFEST_FILE_NAME: &str = "manifest.jsonl";

/// One Manifest line: one registered work, exactly as the doc example
/// spells it (see the module docs for the `aweme_id` → `work_id`
/// mapping).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestRecord {
    /// The work's date `YYYY-MM-DD` in the platform's home-market clock
    /// (fixed UTC+8 — the same conversion the naming engine's `{date}`
    /// variable uses, via [`crate::storage::naming::publish_date`]);
    /// `null` when the publish time is unknown.
    pub date: Option<String>,
    /// The platform identifier (T 1.1 `PlatformId`), e.g. `douyin`.
    pub platform: String,
    /// The platform-side work id — the doc example's `aweme_id`.
    pub work_id: String,
    /// The author's display name at collection time.
    pub author_name: String,
    /// The author's platform-side id (douyin: sec_uid); `null` when the
    /// platform reports no author id.
    pub author_id: Option<String>,
    /// The work's description text.
    pub desc: Option<String>,
    /// The content shape's stable code: `video` | `image_gallery` |
    /// `image` (T 1.1 `WorkType::code`).
    pub media_type: String,
    /// The video tier the pipeline actually served (FR-DL-09-A2 实际
    /// 档位, migration 003); `null`/absent when no tier was selected.
    ///
    /// Additive (T 1.8): absent keys parse as `None`, so pre-003
    /// Manifest lines stay readable; new registrations write the key
    /// whenever a tier was served, and `rebuild_manifest` regenerates
    /// it from the stored column — absent for entries that predate
    /// 003 (their tier was never recorded).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actual_quality: Option<String>,
    /// Whether any served primary stream was watermarked (FR-DL-10-A2,
    /// migration 003). `Some(false)` is a recorded clean fact; absent
    /// keys (pre-003 lines) parse as `None`.
    ///
    /// Additive (T 1.8): new registrations always write the fact;
    /// `rebuild_manifest` regenerates it from the stored column —
    /// `Some(false)` for entries that predate 003, whose watermark
    /// state was never recorded (the migration default reads 0; the
    /// rebuilt line then carries the default, not a recorded fact —
    /// the accepted additive-migration consequence, see
    /// `library::manifest_record_for`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watermarked: Option<bool>,
    /// Tags at collection time. Always `[]` in M1 (see module docs).
    #[serde(default)]
    pub tags: Vec<String>,
    /// The work's file names, in registration order.
    pub file_names: Vec<String>,
    /// The unique containing directories of those files, relative to
    /// the library root, `/`-separated with the trailing `/` of the doc
    /// example (a work's files all live in its one work directory, so
    /// this is typically a one-element list).
    pub file_paths: Vec<String>,
    /// Unix-epoch seconds of publication; `null` when unknown.
    pub publish_timestamp: Option<i64>,
    /// Registration time, RFC3339 UTC (`YYYY-MM-DDTHH:MM:SSZ`) — the
    /// same string the SQLite `library_entry.recorded_at` column holds,
    /// so `rebuild_manifest` regenerates byte-identical lines.
    pub recorded_at: String,
}

impl ManifestRecord {
    /// The record as one JSONL line, ending in `\n`.
    ///
    /// Infallible by construction: this struct holds only strings,
    /// integers, and sequences of them, and `serde_json`'s compact
    /// writer emits no interior newline (control characters are
    /// escaped), so the result is always exactly one line.
    pub fn to_line(&self) -> String {
        let mut line =
            serde_json::to_string(self).expect("a flat struct of strings serializes infallibly");
        line.push('\n');
        line
    }

    /// Parses one Manifest line. Tolerates (and strips) a trailing
    /// newline — including a CRLF leftover from a hand-edited file.
    pub fn from_line(line: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(line.trim_end())
    }
}

/// The Manifest file of one library root: `{root}/manifest.jsonl`.
///
/// All methods are plain blocking I/O — callers keep database and file
/// work off the render thread (AGENTS.md), same as every other storage
/// operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    /// Absolute path of the manifest file.
    path: PathBuf,
}

impl Manifest {
    /// The manifest of the given library root.
    pub fn new(library_root: &Path) -> Self {
        Self {
            path: library_root.join(MANIFEST_FILE_NAME),
        }
    }

    /// The manifest file path (`{root}/manifest.jsonl`).
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Appends one record as a new line (INV-LIB-03).
    ///
    /// The torn-tail defense runs first: a file that does not end in
    /// `\n` (a crash mid-append) gets its fragment terminated by one
    /// `\n` before the new line is written, so the fragment never
    /// merges with the new line. Existing bytes are never rewritten —
    /// the file only ever grows.
    pub fn append(&self, record: &ManifestRecord) -> Result<(), ManifestError> {
        // `read` for the tail probe, `append` so every write lands at the
        // end of file regardless of the probe's seek, `create` because a
        // fresh library root has no manifest yet.
        let mut file = OpenOptions::new()
            .read(true)
            .append(true)
            .create(true)
            .open(&self.path)
            .map_err(|source| ManifestError::Open {
                path: self.path.clone(),
                source,
            })?;
        terminate_torn_tail(&mut file, &self.path)?;
        file.write_all(record.to_line().as_bytes())
            .and_then(|()| file.flush())
            .map_err(|source| ManifestError::Append {
                path: self.path.clone(),
                source,
            })
    }

    /// Rebuilds the whole file from `records` — the projection's
    /// recovery verb (FR-LB-03-A3, 库与账号模型 §1.3: a damaged
    /// Manifest is rebuilt from SQLite + disk).
    ///
    /// The records are written to a `{manifest}.part` sibling, synced,
    /// then atomically renamed over the manifest — the same
    /// fsync-before-rename discipline the downloader applies
    /// (INV-LIB-05), so a crash mid-rebuild can only leave the old
    /// manifest plus a `.part` that the next rebuild overwrites. See
    /// the module docs for why replacing the file is the one sanctioned
    /// exception to append-only.
    pub fn rebuild(&self, records: &[ManifestRecord]) -> Result<(), ManifestError> {
        let part = self.part_path();
        let stage_err = |stage: &'static str, source: io::Error| ManifestError::Rebuild {
            path: self.path.clone(),
            stage,
            source,
        };

        let mut file = File::create(&part).map_err(|source| stage_err("create", source))?;
        for record in records {
            file.write_all(record.to_line().as_bytes())
                .map_err(|source| stage_err("write", source))?;
        }
        file.sync_all()
            .map_err(|source| stage_err("sync", source))?;
        drop(file);
        fs::rename(&part, &self.path).map_err(|source| stage_err("rename", source))
    }

    /// The rebuild scratch file: `{manifest}.part`, the `.part`
    /// convention INV-LIB-05 established for partial writes.
    fn part_path(&self) -> PathBuf {
        let mut name = self
            .path
            .file_name()
            .expect("the manifest path always has a file name")
            .to_os_string();
        name.push(".part");
        self.path
            .parent()
            .expect("the manifest path always has a parent")
            .join(name)
    }
}

/// Terminates a torn tail, if any: when the file's last byte is not
/// `\n`, appends one so the fragment cannot merge with the next line.
///
/// Append-mode writes go to end-of-file regardless of the seek the
/// probe performs, so the compensating newline lands exactly after the
/// fragment.
fn terminate_torn_tail(file: &mut File, path: &Path) -> Result<(), ManifestError> {
    let fail = |source: io::Error| ManifestError::Append {
        path: path.to_path_buf(),
        source,
    };
    let len = file.metadata().map_err(fail)?.len();
    if len == 0 {
        return Ok(());
    }
    // The seek is only for the probe's read; the write below still
    // lands at end-of-file.
    file.seek(SeekFrom::Start(len - 1)).map_err(fail)?;
    let mut last = [0_u8; 1];
    file.read_exact(&mut last).map_err(fail)?;
    if last[0] != b'\n' {
        file.write_all(b"\n").map_err(fail)?;
    }
    Ok(())
}

/// Failures of the Manifest file operations. Every variant carries the
/// file path and keeps the underlying I/O failure in the `source` chain,
/// matching the storage layer's error style (`DbError`).
#[derive(Debug, thiserror::Error)]
pub enum ManifestError {
    /// The manifest file cannot be opened (missing directory, locked
    /// file, permissions).
    #[error("cannot open the manifest {path} for appending")]
    Open {
        /// The manifest file path.
        path: PathBuf,
        #[source]
        source: io::Error,
    },

    /// A write to the manifest failed (torn-tail fixup or the new line).
    #[error("cannot append to the manifest {path}")]
    Append {
        /// The manifest file path.
        path: PathBuf,
        #[source]
        source: io::Error,
    },

    /// A rebuild step failed (`stage` names it); the old manifest file
    /// is untouched.
    #[error("cannot rebuild the manifest {path}: {stage} failed")]
    Rebuild {
        /// The manifest file path.
        path: PathBuf,
        /// The failed step: create / write / sync / rename.
        stage: &'static str,
        #[source]
        source: io::Error,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::test_support::temp_dir;

    /// A fresh temp directory (created) plus its Manifest.
    fn manifest_in(label: &str) -> (crate::storage::test_support::TempDir, Manifest) {
        let tmp = temp_dir(label);
        fs::create_dir_all(&tmp.path).unwrap();
        let manifest = Manifest::new(&tmp.path);
        (tmp, manifest)
    }

    /// The exact record of the data-model example (§“Manifest JSONL 格式”)：
    /// the T 1.8 example — `work_id` (formerly spelled `aweme_id`; see the
    /// example's 键名历史 note) plus the download-facts pair.
    fn data_model_sample() -> ManifestRecord {
        ManifestRecord {
            date: Some("2024-02-07".to_string()),
            platform: "douyin".to_string(),
            work_id: "7331203341890049058".to_string(),
            author_name: "创作者昵称".to_string(),
            author_id: Some("MS4wLjAB...".to_string()),
            desc: Some("作品描述".to_string()),
            media_type: "video".to_string(),
            actual_quality: Some("1080p".to_string()),
            watermarked: Some(false),
            tags: vec!["旅行".to_string(), "风景".to_string()],
            file_names: vec!["2024-02-07_标题_7331203341890049058.mp4".to_string()],
            file_paths: vec!["抖音/作者/post/2024-02-07_标题_7331203341890049058/".to_string()],
            publish_timestamp: Some(1_707_292_800),
            recorded_at: "2026-12-02T10:00:00Z".to_string(),
        }
    }

    #[test]
    fn line_matches_the_data_model_sample_byte_for_byte() {
        // FR-LB-03 line format: the doc example, with the download-facts
        // pair (T 1.8) after `media_type`.
        assert_eq!(
            data_model_sample().to_line(),
            "{\"date\":\"2024-02-07\",\"platform\":\"douyin\",\"work_id\":\
             \"7331203341890049058\",\"author_name\":\"创作者昵称\",\"author_id\":\
             \"MS4wLjAB...\",\"desc\":\"作品描述\",\"media_type\":\"video\",\
             \"actual_quality\":\"1080p\",\"watermarked\":false,\"tags\":\
             [\"旅行\",\"风景\"],\"file_names\":[\"2024-02-07_标题_7331203341890049058.mp4\"],\
             \"file_paths\":[\"抖音/作者/post/2024-02-07_标题_7331203341890049058/\"],\
             \"publish_timestamp\":1707292800,\"recorded_at\":\"2026-12-02T10:00:00Z\"}\n"
        );
    }

    #[test]
    fn lines_roundtrip_through_parse() {
        // CJK, emoji, multiline desc, and nulls all survive one line.
        let mut record = data_model_sample();
        record.desc = Some("第一行\n第二行 😀 𝄞".to_string());
        record.publish_timestamp = None;
        record.date = None;
        record.author_id = None;
        record.tags = Vec::new();

        let line = record.to_line();
        assert_eq!(line.matches('\n').count(), 1, "exactly one line");
        assert_eq!(ManifestRecord::from_line(&line).ok(), Some(record.clone()));
        // A trailing newline (as read back from the file) parses too.
        assert_eq!(ManifestRecord::from_line(line.as_str()).ok(), Some(record));
    }

    #[test]
    fn missing_optional_fields_still_parse() {
        // `tags` defaults: a hand-trimmed line without it stays readable —
        // forward compatibility of the line format.
        let line = "{\"platform\":\"douyin\",\"work_id\":\"1\",\"author_name\":\"a\",\
                    \"media_type\":\"video\",\"file_names\":[],\"file_paths\":[],\
                    \"recorded_at\":\"2026-12-02T10:00:00Z\"}";
        let record = ManifestRecord::from_line(line).expect("parses without tags");
        assert!(record.tags.is_empty());

        // A pre-003 line (T 1.7's shape, before the download-facts keys)
        // parses the same way — the additive evolution keeps old lines
        // readable and reports both facts as never-recorded.
        let pre_003 = "{\"date\":\"2024-02-07\",\"platform\":\"douyin\",\"work_id\":\
                       \"7331203341890049058\",\"author_name\":\"创作者昵称\",\"author_id\":\
                       \"MS4wLjAB...\",\"desc\":\"作品描述\",\"media_type\":\"video\",\"tags\":\
                       [\"旅行\"],\"file_names\":[\"a.mp4\"],\"file_paths\":[\"抖音/a/\"],\
                       \"publish_timestamp\":1707292800,\"recorded_at\":\"2026-12-02T10:00:00Z\"}";
        let legacy = ManifestRecord::from_line(pre_003).expect("a pre-003 line parses");
        assert_eq!(legacy.actual_quality, None, "the tier was never recorded");
        assert_eq!(legacy.watermarked, None, "the mark was never recorded");
        // Re-serializing it keeps the old shape (skip-when-None), so a
        // rebuild of pre-003 entries never invents the new keys.
        assert!(!legacy.to_line().contains("actual_quality"));
        assert!(!legacy.to_line().contains("watermarked"));
    }

    #[test]
    fn append_grows_the_file_one_line_per_record() {
        let (_tmp, manifest) = manifest_in("manifest-append");

        manifest.append(&data_model_sample()).unwrap();
        manifest.append(&data_model_sample()).unwrap();

        let text = fs::read_to_string(manifest.path()).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);
        for line in lines {
            assert_eq!(
                ManifestRecord::from_line(line).ok(),
                Some(data_model_sample())
            );
        }
    }

    #[test]
    fn append_never_rewrites_existing_bytes() {
        // INV-LIB-03: append-only — after the second append the file
        // begins with exactly the bytes the first append left.
        let (_tmp, manifest) = manifest_in("manifest-append-only");

        manifest.append(&data_model_sample()).unwrap();
        let after_first = fs::read(manifest.path()).unwrap();

        let mut second = data_model_sample();
        second.work_id = "7331203341890049059".to_string();
        manifest.append(&second).unwrap();
        let after_second = fs::read(manifest.path()).unwrap();

        assert!(after_second.starts_with(&after_first));
        assert_eq!(
            after_second.len(),
            after_first.len() + second.to_line().len()
        );
    }

    #[test]
    fn append_terminates_a_torn_tail_before_the_new_line() {
        // The crash-mid-append state: a fragment without the trailing
        // newline. The next append must not merge with it.
        let (_tmp, manifest) = manifest_in("manifest-torn");

        // One complete line, then a torn fragment of what would have
        // been the next line.
        manifest.append(&data_model_sample()).unwrap();
        let intact = fs::read(manifest.path()).unwrap();
        let fragment = "{\"date\":\"2024-02-07\",\"platform\":\"do";
        {
            let mut file = OpenOptions::new()
                .append(true)
                .open(manifest.path())
                .unwrap();
            file.write_all(fragment.as_bytes()).unwrap();
        }

        let mut next = data_model_sample();
        next.work_id = "7331203341890049059".to_string();
        manifest.append(&next).unwrap();

        let text = fs::read_to_string(manifest.path()).unwrap();
        // The complete history line is untouched, then the terminated
        // fragment, then the new line — and the new line parses.
        assert!(text.starts_with(String::from_utf8_lossy(&intact).as_ref()));
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 3, "fragment, both records");
        assert_eq!(lines[1], fragment);
        assert_eq!(ManifestRecord::from_line(lines[2]).ok(), Some(next));
        // The fragment itself is the invalid middle line (a future
        // import skips it and reports its line number).
        assert!(ManifestRecord::from_line(lines[1]).is_err());
    }

    #[test]
    fn rebuild_replaces_the_content_with_all_records() {
        // FR-LB-03-A3: rebuild regenerates the full list from the caller
        // (in production: SQLite), sweeping crash debris away.
        let (_tmp, manifest) = manifest_in("manifest-rebuild");

        // Crash debris: a valid line plus a torn tail.
        let first = data_model_sample();
        let mut second = data_model_sample();
        second.work_id = "7331203341890049059".to_string();
        manifest.append(&first).unwrap();
        {
            let mut file = OpenOptions::new()
                .append(true)
                .open(manifest.path())
                .unwrap();
            file.write_all(b"{\"date\":\"2024-0").unwrap();
        }

        manifest.rebuild(&[first.clone(), second.clone()]).unwrap();

        let text = fs::read_to_string(manifest.path()).unwrap();
        assert_eq!(text, format!("{}{}", first.to_line(), second.to_line()));
        // The .part scratch file is renamed away.
        assert!(!manifest.part_path().exists());
    }

    #[test]
    fn rebuild_overwrites_an_existing_manifest_and_survives_repeats() {
        let (_tmp, manifest) = manifest_in("manifest-rebuild-repeat");
        let first = data_model_sample();

        manifest.rebuild(std::slice::from_ref(&first)).unwrap();
        manifest.rebuild(std::slice::from_ref(&first)).unwrap();

        let text = fs::read_to_string(manifest.path()).unwrap();
        assert_eq!(text, first.to_line());
    }
}
