//! Download options — the user's download configuration (UL #10 下载配置).
//!
//! A pure value object: what to save (content switches), at which quality
//! (tier choice), and under which naming template. The M1 scope is the
//! single-work pipeline, so the snapshot is exactly the three groups
//! FR-DL-08 names: 内容开关 (video / cover / music / avatar / metadata
//! JSON), 画质档位, and the 命名模板.
//!
//! # 配置快照 (the snapshot semantics, UL #10)
//!
//! A run samples its options **once, at creation** and then executes on
//! that frozen copy: the execution path reads `self.options` only and
//! never touches the global defaults again, so a global-defaults edit
//! made between task creation and execution cannot leak into the run
//! (FR-DL-08-A2). The sampling itself belongs to [`OptionsSource`] —
//! the engine consults it only inside the creation entry point, never
//! during execution.
//!
//! # Defaults (FR-DL-08-A1)
//!
//! A fresh install snapshots exactly [`DownloadOptions::default`]:
//! video on, every other switch off, the highest available quality, and
//! the default naming template `{date}_{title}_{id}`.

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::storage::database::DbError;
use crate::storage::naming::DEFAULT_TEMPLATE;
use crate::storage::settings::SettingsStore;

// ---------------------------------------------------------------------------
// The value object
// ---------------------------------------------------------------------------

/// The content switches: what parts of a work to save (FR-DL-08 内容开关).
/// Five independent booleans; see [`DownloadOptions`] for the defaults.
/// Every field carries its serde default so a partial IPC payload (or a
/// stored-settings gap) keeps the documented default per missing field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContentSwitches {
    /// The work's primary media: the video file of a video work, the
    /// images (and their live-photo videos) of a gallery work — the
    /// one switch that must be on for the collection to have any media
    /// at all.
    #[serde(default = "default_true")]
    pub video: bool,
    /// The work's cover image (`{work}_cover.jpg`).
    #[serde(default)]
    pub cover: bool,
    /// The work's music track (`{work}_music.*`).
    #[serde(default)]
    pub music: bool,
    /// The author's avatar (`{work}_avatar.*`).
    #[serde(default)]
    pub avatar: bool,
    /// The normalized metadata as a JSON file (`{work}_data.json`).
    #[serde(default)]
    pub metadata_json: bool,
}

/// The video switch's serde default (`true` — the one switch a fresh
/// install keeps on).
fn default_true() -> bool {
    true
}

impl ContentSwitches {
    /// Whether every switch is off — a run with nothing to save (the
    /// pipeline refuses such a snapshot with a readable error instead
    /// of downloading nothing and failing registration, which needs at
    /// least one file).
    pub fn none_enabled(self) -> bool {
        !(self.video || self.cover || self.music || self.avatar || self.metadata_json)
    }
}

impl Default for ContentSwitches {
    fn default() -> Self {
        // FR-DL-08-A1: 视频开、其余关.
        Self {
            video: true,
            cover: false,
            music: false,
            avatar: false,
            metadata_json: false,
        }
    }
}

/// Which quality tier to pick when a work offers several (FR-DL-09).
///
/// `Highest` (the default) takes the highest available tier;
/// `Preferred(label)` asks for one named tier (e.g. `"1080p"`) and falls
/// back to the nearest available one below it when absent — the
/// pipeline records the tier actually served in the run outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QualityChoice {
    /// The highest available tier (默认最高).
    Highest,
    /// A named tier label, e.g. `"1080p"`; falls back to the
    /// next-highest available tier when missing.
    Preferred(String),
}

impl Default for QualityChoice {
    fn default() -> Self {
        Self::Highest
    }
}

impl QualityChoice {
    /// Parses a stored/IPC quality value: empty, or `"highest"`
    /// (case-insensitive), selects [`QualityChoice::Highest`]; any other
    /// non-empty string asks for that named tier (trimmed). A blank-ish
    /// label therefore degrades to the default instead of a tier name
    /// of whitespace.
    pub fn parse(value: &str) -> Self {
        let trimmed = value.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("highest") {
            Self::Highest
        } else {
            Self::Preferred(trimmed.to_owned())
        }
    }

    /// The IPC/storage spelling: `"highest"` or the preferred label.
    pub fn as_str(&self) -> &str {
        match self {
            Self::Highest => "highest",
            Self::Preferred(label) => label.as_str(),
        }
    }
}

// String-shaped over IPC/storage so the frontend sends a plain label
// ("highest" | "1080p" | …) instead of a tagged enum.
impl Serialize for QualityChoice {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for QualityChoice {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Self::parse(&String::deserialize(deserializer)?))
    }
}

/// The batch listing filters (T 2.2, FR-DL-02 时间/数量上限): the
/// discovery caps the J2 advanced drawer sets — a pure value object
/// frozen into the options snapshot at task creation like everything
/// else (UL #10). `Default` is "no filters": a plain batch run pages
/// the whole listing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ListingFilters {
    /// 数量上限: stop discovery after this many in-scope works (`None` —
    /// no cap; FR-DL-02 时间/数量上限). Counted on in-scope discoveries
    /// **new to this run** — a work the run already discovered (a
    /// retried page's repeat) does not consume the cap twice, but a
    /// re-run's fetch-boundary skip does (a discovery budget, not a
    /// download budget — the walk's own accounting; see the listing
    /// module's docs).
    #[serde(default)]
    pub max_works: Option<u32>,
    /// 时间范围 since (Unix-epoch seconds): keep works published at or
    /// after this moment. The filter compares each discovered work's
    /// `published_at` (FR-DL-02's caliber); a work with no reported
    /// publish time is kept (宁可多查不漏 — the T 2.5 cursors refine).
    #[serde(default)]
    pub since: Option<i64>,
    /// 时间范围 until (Unix-epoch seconds): keep works published at or
    /// before this moment.
    #[serde(default)]
    pub until: Option<i64>,
}

impl ListingFilters {
    /// Whether a discovered work's publish time falls inside the window
    /// ([`Self::since`], [`Self::until`]). A missing timestamp passes
    /// (the range cannot judge it; the incremental cursors of T 2.5 own
    /// the precise caliber).
    pub fn accepts_publish_time(&self, published_at: Option<i64>) -> bool {
        match published_at {
            Some(at) => {
                let since_ok = match self.since {
                    Some(since) => at >= since,
                    None => true,
                };
                let until_ok = match self.until {
                    Some(until) => at <= until,
                    None => true,
                };
                since_ok && until_ok
            }
            None => true,
        }
    }
}

/// The download configuration snapshot (UL #10 下载配置) — a plain value
/// object, cloned whole at task creation and never re-sampled during
/// execution (see the module docs for the snapshot semantics).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadOptions {
    /// What to save (内容开关).
    #[serde(default = "default_switches")]
    pub switches: ContentSwitches,
    /// Which quality tier to prefer (画质档位).
    #[serde(default)]
    pub quality: QualityChoice,
    /// The work-layer naming template (命名模板, LIB-DIR-01); validated
    /// when the pipeline builds its naming engine.
    #[serde(default = "default_naming_template")]
    pub naming_template: String,
    /// The batch listing filters (T 2.2): the J2 drawer's 数量上限 and
    /// 时间范围. `#[serde(default)]` keeps every snapshot stored before
    /// T 2.2 loading with its documented defaults (no filters).
    #[serde(default)]
    pub listing: ListingFilters,
}

impl DownloadOptions {
    /// The fresh-install snapshot (FR-DL-08-A1): video on, every other
    /// switch off, highest quality, the default naming template.
    pub fn fresh_install() -> Self {
        Self::default()
    }
}

fn default_switches() -> ContentSwitches {
    ContentSwitches::default()
}

fn default_naming_template() -> String {
    DEFAULT_TEMPLATE.to_owned()
}

impl Default for DownloadOptions {
    fn default() -> Self {
        Self {
            switches: ContentSwitches::default(),
            quality: QualityChoice::default(),
            naming_template: default_naming_template(),
            listing: ListingFilters::default(),
        }
    }
}

// ---------------------------------------------------------------------------
// The global-defaults source
// ---------------------------------------------------------------------------

/// Where the global defaults live: the settings keys a fresh install
/// has no values for (so [`DownloadOptions::default`] answers), each
/// named `download.<field>`.
pub mod setting_keys {
    /// 内容开关: the primary-media switch.
    pub const VIDEO: &str = "download.video";
    /// 内容开关: the cover switch.
    pub const COVER: &str = "download.cover";
    /// 内容开关: the music switch.
    pub const MUSIC: &str = "download.music";
    /// 内容开关: the avatar switch.
    pub const AVATAR: &str = "download.avatar";
    /// 内容开关: the metadata-JSON switch.
    pub const METADATA_JSON: &str = "download.metadata_json";
    /// 画质档位: `"highest"` (or empty) or a named tier label.
    pub const QUALITY: &str = "download.quality";
    /// 命名模板: the work-layer template string.
    pub const NAMING_TEMPLATE: &str = "download.naming_template";
    /// 判重补下 (T 2.5, TSK-14's fork): whether a work whose library
    /// entry exists but whose file is missing is re-downloaded at the
    /// fetch boundary. **Live-read per run, never part of the frozen
    /// snapshot** — see [`OptionsSource::redownload_missing`] for the
    /// placement ruling (the `download.*` family is this setting's
    /// home; its read pattern is the run-scoped one, not the
    /// creation-scoped one).
    pub const REDOWNLOAD_MISSING: &str = "download.redownload_missing";
}

/// The global-defaults source the engine samples at task creation —
/// the one seam between the editable global settings and the frozen
/// per-run snapshot. Implementations are consulted exactly once per
/// created run (see the module docs); they may block (settings reads
/// are SQLite), which is why the engine calls them through
/// `spawn_blocking`.
pub trait OptionsSource: Send + Sync {
    /// Samples the current global defaults.
    fn defaults(&self) -> Result<DownloadOptions, DbError>;

    /// Whether the fetch-boundary dedup re-downloads a work whose
    /// library entry exists but whose file is missing (T 2.5, TSK-14's
    /// `redownload_missing` fork; FR-LB-07-A2).
    ///
    /// **Live-read, deliberately outside the snapshot**: unlike
    /// [`Self::defaults`] (sampled once at task *creation* and frozen,
    /// UL #10), this value is sampled once per *spawned run* —
    /// FR-LB-07-H1 pins "补下行为随配置切换" (flip the setting, re-run,
    /// the behavior follows), which a creation-time snapshot would
    /// defeat for every existing task. It is a dedup policy of the
    /// library, not download-content configuration, so it never enters
    /// `DownloadOptions`.
    ///
    /// The default answers the documented fresh-install default
    /// `false` (skip — missing-file reconciliation is FR-LB-08's
    /// explicit verb, Phase 3; the task run itself stays silent).
    /// No spec pins the default; see the T 2.5 report's ASSUMPTION.
    fn redownload_missing(&self) -> Result<bool, DbError> {
        Ok(false)
    }
}

/// The settings-backed global defaults (M1): reads the `download.*`
/// keys, falling back to [`DownloadOptions::default`] per missing key —
/// a fresh install has none of them stored, so its snapshot is exactly
/// the documented defaults (FR-DL-08-A1). A corrupted value (a stored
/// boolean that is not `0`/`1`) also falls back to the default rather
/// than breaking task creation: the settings UI validates on save, and
/// a bad row should not take the paste-and-collect journey down.
pub struct SettingsOptionsSource {
    store: SettingsStore,
}

impl SettingsOptionsSource {
    /// Wraps the store holding the `download.*` keys.
    pub fn new(store: SettingsStore) -> Self {
        Self { store }
    }

    /// Reads one boolean switch with its fallback — tolerating a
    /// corrupted row (a stored value that is not `0`/`1`) by falling
    /// back, so a damaged settings row cannot break task creation.
    fn bool_or(&self, key: &str, fallback: bool) -> bool {
        self.store
            .get_bool(key)
            .map(|stored| stored.unwrap_or(fallback))
            .unwrap_or(fallback)
    }
}

impl OptionsSource for SettingsOptionsSource {
    fn defaults(&self) -> Result<DownloadOptions, DbError> {
        let default = DownloadOptions::default();
        let switches = ContentSwitches {
            video: self.bool_or(setting_keys::VIDEO, default.switches.video),
            cover: self.bool_or(setting_keys::COVER, default.switches.cover),
            music: self.bool_or(setting_keys::MUSIC, default.switches.music),
            avatar: self.bool_or(setting_keys::AVATAR, default.switches.avatar),
            metadata_json: self
                .bool_or(setting_keys::METADATA_JSON, default.switches.metadata_json),
        };
        let quality = self
            .store
            .get_string(setting_keys::QUALITY)?
            .map(|value| QualityChoice::parse(&value))
            .unwrap_or_default();
        let naming_template = self
            .store
            .get_string(setting_keys::NAMING_TEMPLATE)?
            .filter(|value| !value.trim().is_empty())
            .unwrap_or(default.naming_template);
        // The listing filters are creation-time drawer settings (the J2
        // advanced options), not global defaults — the source answers
        // "no filters" for them, so a batch task without explicit
        // filters pages the whole listing.
        Ok(DownloadOptions {
            switches,
            quality,
            naming_template,
            listing: default.listing,
        })
    }

    /// T 2.5: the live `redownload_missing` read (per spawned run, see
    /// the trait's docs) — the same tolerant fallback as the switches
    /// (`bool_or`): a fresh install has no row (→ the default `false`),
    /// and a corrupted row degrades to the default rather than breaking
    /// the run.
    fn redownload_missing(&self) -> Result<bool, DbError> {
        Ok(self.bool_or(setting_keys::REDOWNLOAD_MISSING, false))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The defaults table FR-DL-08-A1 pins: video on, the other four
    /// switches off, highest quality, the default template — and, since
    /// T 2.2, no listing filters (a plain batch run pages the whole
    /// listing; the drawer sets the caps per task).
    #[test]
    fn fresh_install_defaults_match_the_spec() {
        let options = DownloadOptions::fresh_install();
        assert!(options.switches.video);
        assert!(!options.switches.cover);
        assert!(!options.switches.music);
        assert!(!options.switches.avatar);
        assert!(!options.switches.metadata_json);
        assert_eq!(options.quality, QualityChoice::Highest);
        assert_eq!(options.naming_template, DEFAULT_TEMPLATE);
        // The empty-switch snapshot is the one shape the pipeline
        // refuses — the defaults are never it.
        assert!(!options.switches.none_enabled());
        // The listing filters default to "none".
        assert_eq!(options.listing, ListingFilters::default());
        assert_eq!(options.listing.max_works, None);
        assert_eq!(options.listing.since, None);
        assert_eq!(options.listing.until, None);
        assert!(options.listing.accepts_publish_time(None));
        assert!(options.listing.accepts_publish_time(Some(i64::MIN)));
    }

    /// A snapshot stored before T 2.2 (no `listing` field in its JSON)
    /// deserializes with the no-filter defaults — `#[serde(default)]`
    /// keeps old rows loading (the task rows' options_json from T 2.1).
    #[test]
    fn pre_t22_snapshots_deserialize_with_no_filters() {
        let legacy = r#"{
            "switches": {"video": true, "cover": false, "music": false, "avatar": false, "metadata_json": false},
            "quality": "highest",
            "naming_template": "{date}_{title}_{id}"
        }"#;
        let options: DownloadOptions =
            serde_json::from_str(legacy).expect("the legacy snapshot loads");
        assert_eq!(options, DownloadOptions::default());
    }

    #[test]
    fn none_enabled_detects_the_empty_switch_set() {
        let off = ContentSwitches {
            video: false,
            cover: false,
            music: false,
            avatar: false,
            metadata_json: false,
        };
        assert!(off.none_enabled());
        // Any single switch on is enough to run.
        for switches in [
            ContentSwitches { cover: true, ..off },
            ContentSwitches { music: true, ..off },
            ContentSwitches {
                avatar: true,
                ..off
            },
            ContentSwitches {
                metadata_json: true,
                ..off
            },
        ] {
            assert!(!switches.none_enabled());
        }
    }

    #[test]
    fn quality_choice_parses_stored_spellings() {
        assert_eq!(QualityChoice::parse(""), QualityChoice::Highest);
        assert_eq!(QualityChoice::parse("  "), QualityChoice::Highest);
        assert_eq!(QualityChoice::parse("highest"), QualityChoice::Highest);
        assert_eq!(QualityChoice::parse("Highest"), QualityChoice::Highest);
        assert_eq!(
            QualityChoice::parse(" 1080p "),
            QualityChoice::Preferred("1080p".to_owned())
        );
        assert_eq!(QualityChoice::Highest.as_str(), "highest");
        assert_eq!(QualityChoice::Preferred("720p".to_owned()).as_str(), "720p");
    }

    #[test]
    fn quality_choice_roundtrips_through_ipc_json() {
        for choice in [
            QualityChoice::Highest,
            QualityChoice::Preferred("1080p".to_owned()),
        ] {
            let text = serde_json::to_string(&choice).expect("serializes");
            let back: QualityChoice = serde_json::from_str(&text).expect("deserializes");
            assert_eq!(back, choice);
        }
    }

    #[test]
    fn options_partial_ipc_json_fills_defaults() {
        // `{}` — the frontend sending nothing meaningful — must
        // deserialize to the documented defaults, not zeroed fields.
        let options: DownloadOptions =
            serde_json::from_str("{}").expect("empty object deserializes");
        assert_eq!(options, DownloadOptions::default());
        // And a partial override keeps the unspecified fields default.
        let options: DownloadOptions =
            serde_json::from_str(r#"{"switches": {"cover": true}}"#).expect("partial overrides");
        assert!(options.switches.cover);
        assert!(options.switches.video, "unspecified fields default");
        assert_eq!(options.naming_template, DEFAULT_TEMPLATE);
    }

    #[test]
    fn settings_source_samples_stored_global_defaults() {
        let store = SettingsStore::open_in_memory().expect("in-memory store");
        // Stored globals: every field round-trips through the keys.
        store
            .set_bool(setting_keys::VIDEO, false)
            .expect("store video");
        store
            .set_bool(setting_keys::COVER, true)
            .expect("store cover");
        store
            .set_bool(setting_keys::MUSIC, true)
            .expect("store music");
        store
            .set_string(setting_keys::QUALITY, "720p")
            .expect("store quality");
        store
            .set_string(setting_keys::NAMING_TEMPLATE, "{id}_{title}")
            .expect("store template");
        let sampled = SettingsOptionsSource::new(store)
            .defaults()
            .expect("sample after storing");
        assert!(!sampled.switches.video);
        assert!(sampled.switches.cover);
        assert!(sampled.switches.music);
        assert!(!sampled.switches.avatar);
        assert!(!sampled.switches.metadata_json);
        assert_eq!(sampled.quality, QualityChoice::Preferred("720p".to_owned()));
        assert_eq!(sampled.naming_template, "{id}_{title}");
    }

    #[test]
    fn settings_source_samples_defaults_from_a_fresh_store() {
        let sampled = SettingsOptionsSource::new(SettingsStore::open_in_memory().expect("store"))
            .defaults()
            .expect("fresh sample");
        assert_eq!(
            sampled,
            DownloadOptions::default(),
            "a fresh install samples the documented defaults (FR-DL-08-A1)"
        );
    }

    #[test]
    fn settings_source_tolerates_corrupted_boolean_rows() {
        let store = SettingsStore::open_in_memory().expect("in-memory store");
        // A corrupted boolean row falls back to that field's default
        // instead of failing task creation.
        store
            .set_string(setting_keys::MUSIC, "not-a-bool")
            .expect("store a corrupted boolean");
        let tolerated = SettingsOptionsSource::new(store)
            .defaults()
            .expect("tolerates corrupted rows");
        assert!(
            !tolerated.switches.music,
            "corrupt row → that field's default"
        );
        assert_eq!(tolerated, DownloadOptions::default());
    }

    /// T 2.5 (TSK-14's fork): `redownload_missing` reads live from the
    /// `download.*` family — absent row → the documented default
    /// `false`; a row written through another connection (the settings
    /// page's shape) flips the answer without rebuilding the source
    /// (FR-LB-07-H1 随配置切换).
    #[test]
    fn redownload_missing_reads_live_with_false_default() {
        let tmp = crate::storage::test_support::temp_db("redownload-live");
        let source =
            SettingsOptionsSource::new(SettingsStore::open(&tmp.path).expect("the store opens"));
        // A fresh install: no row, the documented default false.
        assert!(!source.redownload_missing().expect("the fresh read"));
        // The settings page's write (its own connection — WAL makes
        // concurrent connections the mode, exactly the app wiring's
        // shape): the very next read through the source flips.
        let writer = SettingsStore::open(&tmp.path).expect("the writer store opens");
        writer
            .set_bool(setting_keys::REDOWNLOAD_MISSING, true)
            .expect("store the flag");
        assert!(source.redownload_missing().expect("the live read"));
        writer
            .set_bool(setting_keys::REDOWNLOAD_MISSING, false)
            .expect("flip the flag back");
        assert!(!source.redownload_missing().expect("the second live read"));
    }

    /// A corrupted `redownload_missing` row (not `0`/`1`) degrades to
    /// the default instead of failing the run spawn — the same ruling
    /// as the content switches (the settings UI validates on save; a
    /// damaged row must not take the run down).
    #[test]
    fn redownload_missing_tolerates_corrupted_rows() {
        let store = SettingsStore::open_in_memory().expect("in-memory store");
        store
            .set_string(setting_keys::REDOWNLOAD_MISSING, "maybe")
            .expect("store a corrupted flag");
        let source = SettingsOptionsSource::new(store);
        assert!(
            !source.redownload_missing().expect("tolerated read"),
            "corrupt row → the default false"
        );
    }
}
