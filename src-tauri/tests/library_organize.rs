//! Library organize suite (T U.17a / FR-LB-10 作品标签 + FR-LB-11 收藏
//! 分组; domain model §1.5, INV-LIB-06 / INV-LIB-07).
//!
//! Fully offline: an in-memory SQLite store plus a temp library root
//! with real (tiny) files, seeded through the real `register_work`
//! contract — the organize operations then run against exactly the truth
//! the registration path wrote (INV-LIB-05 order, sizes verified).
//!
//! The automatic acceptance scenarios, one test each:
//!
//! * **FR-LB-10-A1** — three entries tagged `灵感`; the tag filter
//!   returns exactly those three, inside the <100ms budget (measured).
//! * **FR-LB-10-A2** — a renamed tag: the old name matches nothing, the
//!   new name hits every entry that carried it.
//! * **FR-LB-10-A3** — paths after organizing are byte-identical to the
//!   paths before: the naming engine's computation, the stored file
//!   lists, the on-disk tree, the Manifest bytes, and the reconcile
//!   report all agree before and after a full round of organizing
//!   (tag / rename / group / untag / delete tag / delete group).
//! * **FR-LB-11-A1** — deleting a group keeps every member entry and
//!   every file.
//! * **FR-LB-11-A2** — an entry in two groups is visible in either.
//! * **Supplement** — a 1000-entry library: the tag filter and the group
//!   browse answer inside the <100ms budget.
//!
//! Plus the table-driven rules the FRs imply (the multi-tag union /
//! intersection, stacking with the facet filters and the search, the
//! stale-key and name refusals, the migration's idempotent replay).

use std::collections::BTreeMap;
use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use lumicatch_lib::storage::database::Database;
use lumicatch_lib::storage::library::{
    LibraryEntryDto, LibraryQuery, LibraryStore, RegisterFile, RegisterInput,
};
use lumicatch_lib::storage::naming::{ListMode, NameInput, NamingConfig, NamingEngine, WorkKind};
use lumicatch_lib::storage::organize::{
    add_entries_to_group, create_group, delete_group, delete_tag, describe_entries, list_groups,
    list_tags, query_library_keys, remove_entries_from_group, rename_group, rename_tag,
    tag_entries, untag_entries, EntryKey, OrganizeError,
};
use lumicatch_lib::storage::verify::verify_library;

/// The FR-LB-10-A1 / supplement response budget (NFR-FLW-01): the Rust
/// query side must answer inside this.
const RESPONSE_BUDGET: Duration = Duration::from_millis(100);

static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn next_id() -> u64 {
    COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// Unique temp directory guard (the `library_browse` suite's pattern).
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "lumicatch-u17a-{}-{}-{}",
            label,
            std::process::id(),
            next_id(),
        ));
        fs::create_dir_all(&path).expect("create the temp library root");
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// A fresh in-memory store over a temp library root.
fn store_in(label: &str) -> (TempDir, LibraryStore) {
    let tmp = TempDir::new(label);
    let store = LibraryStore::new(Database::open_in_memory().unwrap(), tmp.path.clone()).unwrap();
    (tmp, store)
}

/// One seeded entry's spec.
struct Spec {
    platform: &'static str,
    author_id: &'static str,
    author_name: &'static str,
    mode: ListMode,
    media_type: WorkKind,
    title: &'static str,
    description: &'static str,
}

/// Registers one spec as work `w{index}` — through the naming engine's
/// own path computation (the FR-LB-02-A1 route: the file lands where the
/// engine places it, so the stored path IS the computed path).
fn register_spec(store: &LibraryStore, engine: &NamingEngine, index: usize, spec: &Spec) {
    let input = NameInput {
        platform: spec.platform.to_owned(),
        work_id: format!("w{index}"),
        title: Some(spec.title.to_owned()),
        author_nickname: spec.author_name.to_owned(),
        author_id: spec.author_id.to_owned(),
        published_at: Some(1_700_000_000 + index as i64),
        fallback_date: None,
        work_kind: spec.media_type,
        mode: spec.mode,
    };
    let work_dir = engine
        .work_dir(&input)
        .expect("the fixture placement computes");
    let path = work_dir.full_path.join(format!("w{index}.mp4"));
    fs::create_dir_all(&work_dir.full_path).unwrap();
    fs::write(&path, format!("fixture video bytes {index}")).unwrap();
    let size = fs::metadata(&path).unwrap().len();
    let outcome = store
        .register_work(&RegisterInput {
            platform: spec.platform.to_owned(),
            work_id: format!("w{index}"),
            author_name: spec.author_name.to_owned(),
            author_id: Some(spec.author_id.to_owned()),
            title: Some(spec.title.to_owned()),
            description: Some(spec.description.to_owned()),
            published_at: Some(1_700_000_000 + index as i64),
            media_type: spec.media_type,
            mode: Some(spec.mode),
            account_id: None,
            run_id: None,
            raw_json: None,
            actual_quality: None,
            watermarked: false,
            files: vec![RegisterFile { path, size }],
        })
        .expect("the fixture registers");
    assert!(matches!(
        outcome,
        lumicatch_lib::storage::library::RegisterOutcome::Created
    ));
}

/// The naming engine over a library root (the default template).
fn engine_for(root: &Path) -> NamingEngine {
    NamingEngine::new(NamingConfig {
        library_root: root.to_path_buf(),
        ..NamingConfig::default()
    })
    .unwrap()
}

/// The known set the exact assertions read off (`library_browse`'s):
///
/// ```text
/// #  platform  author        mode     type            title
/// 0  douyin    author-a 甲作者  post     video           旅行日记一
/// 1  douyin    author-a 甲作者  post     video           旅行日记二
/// 2  douyin    author-b 乙作者  like     image_gallery   城市漫步
/// 3  tiktok    author-c 丙作者  collect video           City walk
/// 4  tiktok    author-c 丙作者  post     image           烹饪教程
/// 5  douyin    author-b 乙作者  post     video           海边教程
/// ```
const KNOWN: &[Spec] = &[
    Spec {
        platform: "douyin",
        author_id: "author-a",
        author_name: "甲作者",
        mode: ListMode::Post,
        media_type: WorkKind::Video,
        title: "旅行日记一",
        description: "海边的风",
    },
    Spec {
        platform: "douyin",
        author_id: "author-a",
        author_name: "甲作者",
        mode: ListMode::Post,
        media_type: WorkKind::Video,
        title: "旅行日记二",
        description: "山间的雾",
    },
    Spec {
        platform: "douyin",
        author_id: "author-b",
        author_name: "乙作者",
        mode: ListMode::Like,
        media_type: WorkKind::ImageGallery,
        title: "城市漫步",
        description: "街角的猫",
    },
    Spec {
        platform: "tiktok",
        author_id: "author-c",
        author_name: "丙作者",
        mode: ListMode::Collect,
        media_type: WorkKind::Video,
        title: "City walk",
        description: "downtown",
    },
    Spec {
        platform: "tiktok",
        author_id: "author-c",
        author_name: "丙作者",
        mode: ListMode::Post,
        media_type: WorkKind::Image,
        title: "烹饪教程",
        description: "三分钟汤面",
    },
    Spec {
        platform: "douyin",
        author_id: "author-b",
        author_name: "乙作者",
        mode: ListMode::Post,
        media_type: WorkKind::Video,
        title: "海边教程",
        description: "旅行准备清单",
    },
];

/// Seeds the known set; answers the root guard and the store.
fn seed_known(label: &str) -> (TempDir, LibraryStore) {
    let (tmp, store) = store_in(label);
    let engine = engine_for(&tmp.path);
    for (index, spec) in KNOWN.iter().enumerate() {
        register_spec(&store, &engine, index, spec);
    }
    (tmp, store)
}

/// The entry key `w{index}` on the platform the known set gives it.
fn key(index: usize) -> EntryKey {
    EntryKey {
        platform: KNOWN[index].platform.to_owned(),
        work_id: format!("w{index}"),
    }
}

/// A query over no filters (the "全部" state).
fn all(limit: i64) -> LibraryQuery {
    LibraryQuery {
        platform: None,
        author_id: None,
        mode: None,
        media_type: None,
        search: None,
        tags: Vec::new(),
        tag_match: None,
        group_id: None,
        offset: 0,
        limit,
    }
}

/// The matched work ids of a query, ascending.
fn ids(store: &LibraryStore, query: &LibraryQuery) -> Vec<String> {
    let mut ids: Vec<String> = store
        .query_library(query)
        .unwrap()
        .entries
        .into_iter()
        .map(|entry| entry.work_id)
        .collect();
    ids.sort();
    ids
}

/// The names in the tag listing, ascending as listed.
fn tag_names(store: &LibraryStore) -> Vec<String> {
    list_tags(store)
        .unwrap()
        .into_iter()
        .map(|tag| tag.name)
        .collect()
}

// ---------------------------------------------------------------------------
// FR-LB-10-A1 — three entries tagged, the filter returns exactly those
// ---------------------------------------------------------------------------

#[test]
fn fr_lb_10_a1_tag_filter_returns_exactly_the_tagged_entries_under_budget() {
    let (_tmp, store) = seed_known("lb10-a1");
    let tag = tag_entries(&store, "灵感", &[key(0), key(2), key(4)]).unwrap();
    assert_eq!(tag.name, "灵感");
    assert_eq!(tag.entry_count, 3);

    let start = Instant::now();
    let page = store
        .query_library(&LibraryQuery {
            tags: vec!["灵感".to_owned()],
            ..all(50)
        })
        .unwrap();
    let elapsed = start.elapsed();

    // Exactly the three tagged entries — no more, no fewer.
    let mut matched: Vec<String> = page.entries.iter().map(|e| e.work_id.clone()).collect();
    matched.sort();
    assert_eq!(matched, vec!["w0", "w2", "w4"]);
    assert_eq!(page.total, 3, "the counter is the tag's, not the page's");
    // Each returned row carries the tag it was matched by.
    for entry in &page.entries {
        assert!(entry.tags.iter().any(|name| name == "灵感"));
    }
    // FR-LB-10-A1's <100ms response budget (measured).
    assert!(
        elapsed < RESPONSE_BUDGET,
        "tag filter took {elapsed:?}, over the {RESPONSE_BUDGET:?} budget"
    );
}

// ---------------------------------------------------------------------------
// FR-LB-10-A2 — the rename moves the filter
// ---------------------------------------------------------------------------

#[test]
fn fr_lb_10_a2_renamed_tag_drops_the_old_name_and_keeps_every_entry() {
    let (_tmp, store) = seed_known("lb10-a2");
    let tag = tag_entries(&store, "灵感", &[key(0), key(1), key(5)]).unwrap();
    let renamed = rename_tag(&store, tag.id, "参考").unwrap();

    // Same row (the id is the stable handle), new name, same members.
    assert_eq!(renamed.id, tag.id);
    assert_eq!(renamed.name, "参考");
    assert_eq!(renamed.entry_count, 3);

    // The old name is no longer a filter: it matches nothing, and it is
    // not an error (an unknown name is a filter nothing carries).
    let stale = store
        .query_library(&LibraryQuery {
            tags: vec!["灵感".to_owned()],
            ..all(50)
        })
        .unwrap();
    assert_eq!(stale.total, 0);
    assert!(stale.entries.is_empty());

    // The new name hits every entry that carried the tag.
    let fresh = ids(
        &store,
        &LibraryQuery {
            tags: vec!["参考".to_owned()],
            ..all(50)
        },
    );
    assert_eq!(fresh, vec!["w0", "w1", "w5"]);

    // The listing carries the new name only; the rows show it too.
    assert_eq!(tag_names(&store), vec!["参考"]);
    for (index, spec) in KNOWN.iter().enumerate() {
        let entry = store
            .lookup(spec.platform, &format!("w{index}"))
            .unwrap()
            .expect("every entry survives the rename");
        assert_eq!(
            entry.title.as_deref(),
            Some(spec.title),
            "the entry is untouched"
        );
    }
    let page = store.query_library(&all(50)).unwrap();
    for entry in &page.entries {
        assert!(
            !entry.tags.iter().any(|name| name == "灵感"),
            "no row may still show the old name"
        );
        if ["w0", "w1", "w5"].contains(&entry.work_id.as_str()) {
            assert_eq!(entry.tags, vec!["参考".to_owned()]);
        } else {
            assert!(entry.tags.is_empty());
        }
    }
}

// ---------------------------------------------------------------------------
// FR-LB-10-A3 — organizing never moves a path (INV-LIB-06 / LIB-DIR-03)
// ---------------------------------------------------------------------------

/// Everything the library says about where a work lives: the naming
/// engine's computed placement per entry, the stored file lists, the
/// on-disk tree (path → length + content hash), and the Manifest bytes.
#[derive(Debug, PartialEq, Eq)]
struct PlacementSnapshot {
    /// The engine's computed full path per entry key.
    computed: Vec<(EntryKey, PathBuf)>,
    /// The stored root-relative file paths per entry key.
    stored: Vec<(EntryKey, Vec<String>)>,
    /// The on-disk tree below the root: portable path → (bytes, hash).
    disk: BTreeMap<String, (u64, u64)>,
    /// The Manifest file's bytes.
    manifest: Vec<u8>,
    /// Whether the reconcile (SQLite ↔ disk) reports the library clean.
    reconcile_clean: bool,
}

/// The path the naming engine computes for one entry — the FR-LB-02-A1
/// route: the same engine and the same input shape the registration
/// pipeline feeds (`WorkMeta → NameInput`), read off the entry's own
/// stored metadata.
fn computed_path(engine: &NamingEngine, entry: &LibraryEntryDto) -> PathBuf {
    let input = NameInput {
        platform: entry.platform.clone(),
        work_id: entry.work_id.clone(),
        title: entry.title.clone(),
        author_nickname: entry.author_name.clone(),
        author_id: entry.author_id.clone().unwrap_or_default(),
        published_at: entry.published_at,
        fallback_date: None,
        work_kind: WorkKind::from_code(&entry.media_type).expect("a stored code"),
        mode: entry
            .mode
            .as_deref()
            .and_then(ListMode::from_code)
            .unwrap_or(ListMode::Post),
    };
    engine
        .work_dir(&input)
        .expect("the placement computes")
        .full_path
}

/// Walks the root and records every regular file's length and hash.
fn disk_snapshot(root: &Path) -> BTreeMap<String, (u64, u64)> {
    let mut files = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).expect("the directory lists") {
            let entry = entry.expect("the directory entry is readable");
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else {
                let bytes = fs::read(&path).expect("the file reads");
                let mut hasher = DefaultHasher::new();
                bytes.hash(&mut hasher);
                let relative = path
                    .strip_prefix(root)
                    .expect("the walk stays below the root")
                    .to_string_lossy()
                    .replace('\\', "/");
                files.insert(relative, (bytes.len() as u64, hasher.finish()));
            }
        }
    }
    files
}

fn placement_snapshot(
    store: &LibraryStore,
    root: &Path,
    engine: &NamingEngine,
) -> PlacementSnapshot {
    let page = store.query_library(&all(200)).unwrap();
    let mut computed = Vec::new();
    let mut stored = Vec::new();
    for entry in &page.entries {
        let key = EntryKey {
            platform: entry.platform.clone(),
            work_id: entry.work_id.clone(),
        };
        computed.push((key.clone(), computed_path(engine, entry)));
        stored.push((
            key,
            entry.files.iter().map(|file| file.path.clone()).collect(),
        ));
    }
    computed.sort_by(|a, b| a.0.work_id.cmp(&b.0.work_id));
    stored.sort_by(|a, b| a.0.work_id.cmp(&b.0.work_id));
    PlacementSnapshot {
        computed,
        stored,
        disk: disk_snapshot(root),
        manifest: fs::read(store.manifest_path()).expect("the Manifest reads"),
        reconcile_clean: verify_library(store)
            .expect("the reconcile runs")
            .is_clean(),
    }
}

#[test]
fn fr_lb_10_a3_paths_are_byte_identical_before_and_after_organizing() {
    let (tmp, store) = store_in("lb10-a3");
    let engine = engine_for(&tmp.path);
    for (index, spec) in KNOWN.iter().enumerate() {
        register_spec(&store, &engine, index, spec);
    }
    let before = placement_snapshot(&store, &tmp.path, &engine);

    // The stored path IS the computed path on the way in (the fixture
    // registered through the engine) — the invariant the rest pins.
    for ((_, computed), (_, stored)) in before.computed.iter().zip(before.stored.iter()) {
        // The computed placement is the work directory; the stored list
        // names the file inside it.
        let file_name = Path::new(&stored[0])
            .file_name()
            .expect("a stored path names a file");
        assert_eq!(
            computed.join(file_name),
            tmp.path.join(stored[0].as_str()),
            "the stored file list is the engine's placement"
        );
    }
    assert!(before.reconcile_clean, "the fixture library starts clean");

    // A full round of organizing — every write the feature has.
    let tag = tag_entries(&store, "灵感", &[key(0), key(1), key(2), key(3)]).unwrap();
    let tag = rename_tag(&store, tag.id, "参考").unwrap();
    let trips = create_group(&store, "旅行合集").unwrap();
    let guides = create_group(&store, "教程").unwrap();
    add_entries_to_group(&store, trips.id, &[key(0), key(4), key(5)]).unwrap();
    add_entries_to_group(&store, guides.id, &[key(4)]).unwrap();
    remove_entries_from_group(&store, trips.id, &[key(4)]).unwrap();
    rename_group(&store, trips.id, "旅行").unwrap();
    untag_entries(&store, tag.id, &[key(3)]).unwrap();
    add_entries_to_group(&store, guides.id, &[key(1), key(2)]).unwrap();
    delete_tag(&store, tag.id).unwrap();
    delete_group(&store, guides.id).unwrap();

    // And the organizing really happened: one group survives with two
    // members, no tag is left.
    let groups = list_groups(&store).unwrap();
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].name, "旅行");
    assert_eq!(groups[0].entry_count, 2);
    assert!(list_tags(&store).unwrap().is_empty());

    let after = placement_snapshot(&store, &tmp.path, &engine);

    // Byte for byte, on every face of "where a work lives".
    assert_eq!(before.computed, after.computed, "the computed paths moved");
    assert_eq!(before.stored, after.stored, "the stored file lists changed");
    assert_eq!(before.disk, after.disk, "a file on disk changed");
    assert_eq!(
        before.manifest, after.manifest,
        "organizing wrote the Manifest"
    );
    assert!(
        after.reconcile_clean,
        "organizing left something for the reconcile to report"
    );
}

// ---------------------------------------------------------------------------
// The multi-tag filter — union / intersection, stacking (table-driven)
// ---------------------------------------------------------------------------

#[test]
fn multi_tag_filter_table_union_intersection_and_stacking() {
    let (_tmp, store) = seed_known("tag-table");
    tag_entries(&store, "甲", &[key(0), key(1), key(2)]).unwrap();
    tag_entries(&store, "乙", &[key(2), key(3)]).unwrap();
    tag_entries(&store, "丙", &[key(4)]).unwrap();

    let table: &[(&[&str], Option<&str>, &[&str])] = &[
        // One tag, either match mode.
        (&["甲"], Some("all"), &["w0", "w1", "w2"]),
        (&["甲"], Some("any"), &["w0", "w1", "w2"]),
        (&["甲"], None, &["w0", "w1", "w2"]),
        // Union: at least one of the names.
        (&["甲", "乙"], Some("any"), &["w0", "w1", "w2", "w3"]),
        // Intersection: every one of the names.
        (&["甲", "乙"], Some("all"), &["w2"]),
        (&["甲", "乙", "丙"], Some("all"), &[]),
        (
            &["甲", "乙", "丙"],
            Some("any"),
            &["w0", "w1", "w2", "w3", "w4"],
        ),
        // A name the library does not have matches nothing.
        (&["不存在"], Some("any"), &[]),
        (&["甲", "不存在"], Some("all"), &[]),
        // The same name twice is one filter.
        (&["甲", "甲"], Some("all"), &["w0", "w1", "w2"]),
    ];
    for (tags, tag_match, expected) in table {
        let query = LibraryQuery {
            tags: tags.iter().map(|tag| tag.to_string()).collect(),
            tag_match: tag_match.map(str::to_owned),
            ..all(50)
        };
        assert_eq!(
            ids(&store, &query),
            expected.iter().map(|id| id.to_string()).collect::<Vec<_>>(),
            "tags {tags:?} match {tag_match:?}"
        );
    }

    // Stacking on the facet filters: the tag dimension is one more
    // AND-composed clause over the same rows.
    let stacked = ids(
        &store,
        &LibraryQuery {
            tags: vec!["甲".to_owned(), "乙".to_owned()],
            tag_match: Some("any".to_owned()),
            platform: Some("tiktok".to_owned()),
            ..all(50)
        },
    );
    assert_eq!(stacked, vec!["w3".to_owned()], "tiktok + (甲 or 乙)");

    let stacked = ids(
        &store,
        &LibraryQuery {
            tags: vec!["甲".to_owned()],
            search: Some("旅行".to_owned()),
            ..all(50)
        },
    );
    assert_eq!(
        stacked,
        vec!["w0".to_owned(), "w1".to_owned()],
        "甲 + the keyword 旅行"
    );

    let stacked = ids(
        &store,
        &LibraryQuery {
            tags: vec!["甲".to_owned()],
            mode: Some("like".to_owned()),
            ..all(50)
        },
    );
    assert_eq!(stacked, vec!["w2".to_owned()], "甲 + the like mode");

    // The key listing is the same query: "select every match" selects
    // exactly what the grid shows.
    let keys = query_library_keys(
        &store,
        &LibraryQuery {
            tags: vec!["甲".to_owned(), "乙".to_owned()],
            tag_match: Some("all".to_owned()),
            ..all(1)
        },
    )
    .unwrap();
    assert_eq!(keys, vec![key(2)]);

    // An unknown match mode degrades to the union, never to an error.
    let degraded = ids(
        &store,
        &LibraryQuery {
            tags: vec!["甲".to_owned(), "乙".to_owned()],
            tag_match: Some("sideways".to_owned()),
            ..all(50)
        },
    );
    assert_eq!(degraded, vec!["w0", "w1", "w2", "w3"]);
}

// ---------------------------------------------------------------------------
// FR-LB-11-A1 — deleting a group keeps the entries and the files
// ---------------------------------------------------------------------------

#[test]
fn fr_lb_11_a1_deleting_a_group_keeps_every_member_entry_and_file() {
    let (tmp, store) = seed_known("lb11-a1");
    let engine = engine_for(&tmp.path);
    let before = placement_snapshot(&store, &tmp.path, &engine);

    let trips = create_group(&store, "旅行合集").unwrap();
    let guides = create_group(&store, "教程").unwrap();
    add_entries_to_group(&store, trips.id, &[key(0), key(1)]).unwrap();
    // w1 belongs to two groups: deleting one must not touch the other.
    add_entries_to_group(&store, guides.id, &[key(1)]).unwrap();
    assert_eq!(list_groups(&store).unwrap().len(), 2);

    // The delete — after the UI's IA-05 confirmation, this is the call.
    delete_group(&store, trips.id).unwrap();

    // The group is gone; the other group and its membership are intact.
    let groups = list_groups(&store).unwrap();
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].id, guides.id);
    assert_eq!(groups[0].entry_count, 1);
    // Browsing the deleted group's id matches nothing (not an error).
    let gone = store
        .query_library(&LibraryQuery {
            group_id: Some(trips.id),
            ..all(50)
        })
        .unwrap();
    assert_eq!(gone.total, 0);

    // Every member entry is still in the library, with its files.
    for index in [0usize, 1] {
        let entry = store
            .lookup(KNOWN[index].platform, &format!("w{index}"))
            .unwrap()
            .expect("the member entry survives");
        assert_eq!(entry.files.len(), 1);
    }
    assert_eq!(store.query_library(&all(50)).unwrap().total, 6);

    // And nothing moved: same paths, same disk tree, same Manifest, and
    // the reconcile stays clean.
    let after = placement_snapshot(&store, &tmp.path, &engine);
    assert_eq!(before.computed, after.computed);
    assert_eq!(before.stored, after.stored);
    assert_eq!(before.disk, after.disk);
    assert_eq!(before.manifest, after.manifest);
    assert!(after.reconcile_clean);
}

// ---------------------------------------------------------------------------
// FR-LB-11-A2 — an entry in two groups shows in either
// ---------------------------------------------------------------------------

#[test]
fn fr_lb_11_a2_an_entry_in_two_groups_is_visible_in_either() {
    let (_tmp, store) = seed_known("lb11-a2");
    let trips = create_group(&store, "旅行合集").unwrap();
    let guides = create_group(&store, "教程").unwrap();
    add_entries_to_group(&store, trips.id, &[key(0), key(1)]).unwrap();
    add_entries_to_group(&store, guides.id, &[key(1), key(4)]).unwrap();

    // Table: each group's browse is exactly its member list.
    let table = [
        (trips.id, vec!["w0".to_owned(), "w1".to_owned()]),
        (guides.id, vec!["w1".to_owned(), "w4".to_owned()]),
    ];
    for (group_id, expected) in table {
        let page = store
            .query_library(&LibraryQuery {
                group_id: Some(group_id),
                ..all(50)
            })
            .unwrap();
        let mut matched: Vec<String> = page.entries.iter().map(|e| e.work_id.clone()).collect();
        matched.sort();
        assert_eq!(matched, expected, "group {group_id}");
        assert_eq!(page.total, expected.len() as i64);
    }

    // w1 is in both listings — and its browse row says so.
    for group_id in [trips.id, guides.id] {
        let page = store
            .query_library(&LibraryQuery {
                group_id: Some(group_id),
                search: Some("旅行日记二".to_owned()),
                ..all(50)
            })
            .unwrap();
        assert_eq!(page.total, 1, "w1 is found through group {group_id}");
        // Trips was created first, so its id is the lower one.
        assert_eq!(page.entries[0].groups, vec![trips.id, guides.id]);
    }

    // Counts agree with the browses; leaving one group keeps the other.
    let groups = list_groups(&store).unwrap();
    assert_eq!(
        groups.iter().map(|g| g.entry_count).collect::<Vec<_>>(),
        vec![2, 2]
    );
    remove_entries_from_group(&store, trips.id, &[key(1)]).unwrap();
    let trips_after = ids(
        &store,
        &LibraryQuery {
            group_id: Some(trips.id),
            ..all(50)
        },
    );
    assert_eq!(trips_after, vec!["w0".to_owned()]);
    let guides_after = ids(
        &store,
        &LibraryQuery {
            group_id: Some(guides.id),
            ..all(50)
        },
    );
    assert_eq!(guides_after, vec!["w1".to_owned(), "w4".to_owned()]);
}

// ---------------------------------------------------------------------------
// The supplement — a 1000-entry library stays inside the budget
// ---------------------------------------------------------------------------

/// Seeds `count` entries the way `library_browse`'s fixture does: two
/// platforms, eight authors, three modes, two work types.
fn seed_thousand(store: &LibraryStore, engine: &NamingEngine, count: usize) {
    const AUTHORS: [(&str, &str); 8] = [
        ("author-0", "作者零"),
        ("author-1", "作者壹"),
        ("author-2", "作者贰"),
        ("author-3", "作者叁"),
        ("author-4", "作者肆"),
        ("author-5", "作者伍"),
        ("author-6", "作者陆"),
        ("author-7", "作者柒"),
    ];
    const MODES: [ListMode; 3] = [ListMode::Post, ListMode::Like, ListMode::Collect];
    for index in 0..count {
        let (author_id, author_name) = AUTHORS[index % 8];
        register_spec(
            store,
            engine,
            index,
            &Spec {
                platform: if index % 3 == 0 { "tiktok" } else { "douyin" },
                author_id,
                author_name,
                mode: MODES[index % 3],
                media_type: if index % 2 == 0 {
                    WorkKind::Video
                } else {
                    WorkKind::ImageGallery
                },
                title: "旅行见闻",
                description: "一条普通的收藏描述",
            },
        );
    }
}

#[test]
fn thousand_entry_library_filters_by_tag_and_group_under_budget() {
    const COUNT: usize = 1000;
    let (tmp, store) = store_in("thousand");
    let engine = engine_for(&tmp.path);
    seed_thousand(&store, &engine, COUNT);

    // 333 entries tagged 灵感 (every third), 500 in one group (every
    // second) — one call each, the batch path the multi-select uses.
    let tagged: Vec<EntryKey> = (0..COUNT)
        .filter(|index| index % 3 == 1)
        .map(|index| EntryKey {
            platform: if index % 3 == 0 { "tiktok" } else { "douyin" }.to_owned(),
            work_id: format!("w{index}"),
        })
        .collect();
    tag_entries(&store, "灵感", &tagged).unwrap();
    let trips = create_group(&store, "旅行合集").unwrap();
    let members: Vec<EntryKey> = (0..COUNT)
        .filter(|index| index % 2 == 0)
        .map(|index| EntryKey {
            platform: if index % 3 == 0 { "tiktok" } else { "douyin" }.to_owned(),
            work_id: format!("w{index}"),
        })
        .collect();
    add_entries_to_group(&store, trips.id, &members).unwrap();

    // The tag filter: the full match set (a 200-row page + the total).
    let start = Instant::now();
    let page = store
        .query_library(&LibraryQuery {
            tags: vec!["灵感".to_owned()],
            ..all(200)
        })
        .unwrap();
    let tag_elapsed = start.elapsed();
    assert_eq!(page.total, 333);
    assert_eq!(page.entries.len(), 200);
    assert!(
        tag_elapsed < RESPONSE_BUDGET,
        "tag filter over 1000 entries took {tag_elapsed:?}, over the {RESPONSE_BUDGET:?} budget"
    );

    // The group browse.
    let start = Instant::now();
    let page = store
        .query_library(&LibraryQuery {
            group_id: Some(trips.id),
            ..all(200)
        })
        .unwrap();
    let group_elapsed = start.elapsed();
    assert_eq!(page.total, 500);
    assert!(
        group_elapsed < RESPONSE_BUDGET,
        "group browse over 1000 entries took {group_elapsed:?}, over the {RESPONSE_BUDGET:?} budget"
    );

    // Stacked with a facet filter, and "select every match" over the same
    // query — the two costs the organize mode adds at scale.
    let start = Instant::now();
    let stacked = store
        .query_library(&LibraryQuery {
            tags: vec!["灵感".to_owned()],
            tag_match: Some("all".to_owned()),
            platform: Some("douyin".to_owned()),
            ..all(200)
        })
        .unwrap();
    let stacked_elapsed = start.elapsed();
    assert_eq!(stacked.total, 333, "every tagged entry is on douyin");
    assert!(
        stacked_elapsed < RESPONSE_BUDGET,
        "stacked filter took {stacked_elapsed:?}, over the {RESPONSE_BUDGET:?} budget"
    );

    let start = Instant::now();
    let keys = query_library_keys(
        &store,
        &LibraryQuery {
            group_id: Some(trips.id),
            ..all(1)
        },
    )
    .unwrap();
    let keys_elapsed = start.elapsed();
    assert_eq!(keys.len(), 500);
    assert!(
        keys_elapsed < RESPONSE_BUDGET,
        "the key listing took {keys_elapsed:?}, over the {RESPONSE_BUDGET:?} budget"
    );
}

// ---------------------------------------------------------------------------
// The refusals (hostile input)
// ---------------------------------------------------------------------------

#[test]
fn tagging_an_entry_the_library_does_not_have_is_refused_whole() {
    let (_tmp, store) = seed_known("stale-entry");
    let stale = EntryKey {
        platform: "douyin".to_owned(),
        work_id: "w-missing".to_owned(),
    };

    // A stale key alone.
    let error = tag_entries(&store, "灵感", std::slice::from_ref(&stale)).unwrap_err();
    assert!(matches!(error, OrganizeError::EntryNotFound { .. }));
    assert_eq!(error.code(), "entry_not_found");

    // A mixed batch — one real entry and one stale key: the whole call
    // is refused and the real entry is left untouched (no partial apply).
    let error = tag_entries(&store, "灵感", &[key(0), stale.clone()]).unwrap_err();
    assert!(matches!(error, OrganizeError::EntryNotFound { .. }));
    assert!(
        list_tags(&store).unwrap().is_empty(),
        "the refused name created no tag"
    );
    assert!(store.query_library(&all(50)).unwrap().entries[0]
        .tags
        .is_empty());

    // The same rule holds for the group side, both directions.
    let group = create_group(&store, "旅行合集").unwrap();
    let error = add_entries_to_group(&store, group.id, &[key(0), stale.clone()]).unwrap_err();
    assert!(matches!(error, OrganizeError::EntryNotFound { .. }));
    assert_eq!(
        list_groups(&store).unwrap()[0].entry_count,
        0,
        "the refused batch added no member"
    );

    // An empty selection applies nothing.
    let error = tag_entries(&store, "灵感", &[]).unwrap_err();
    assert_eq!(error.code(), "empty_selection");
}

#[test]
fn renaming_onto_an_existing_name_is_refused_and_changes_nothing() {
    let (_tmp, store) = seed_known("name-taken");
    let first = tag_entries(&store, "灵感", &[key(0)]).unwrap();
    let tutorials = tag_entries(&store, "教程", &[key(1)]).unwrap();

    // Tag onto a tag's name.
    let error = rename_tag(&store, tutorials.id, "灵感").unwrap_err();
    assert!(matches!(error, OrganizeError::NameTaken { .. }));
    assert_eq!(error.code(), "name_taken");
    let mut names = tag_names(&store);
    names.sort();
    assert_eq!(
        names,
        vec!["教程", "灵感"],
        "the refused rename changed no name"
    );

    // The same for groups; and the two kinds do not share a namespace.
    let trips = create_group(&store, "旅行合集").unwrap();
    let renamed = rename_group(&store, trips.id, "灵感").unwrap();
    assert_eq!(renamed.name, "灵感", "a tag's name is free for a group");
    let other = create_group(&store, "教程").unwrap();
    let error = rename_group(&store, other.id, "灵感").unwrap_err();
    assert!(matches!(error, OrganizeError::NameTaken { .. }));

    // Blank / oversized / control-character names are refused by name.
    assert_eq!(create_group(&store, "  ").unwrap_err().code(), "name_empty");
    assert_eq!(
        rename_tag(&store, first.id, "").unwrap_err().code(),
        "name_empty"
    );
    let long: String = "标".repeat(65);
    assert_eq!(
        rename_tag(&store, first.id, &long).unwrap_err().code(),
        "name_too_long"
    );
    assert_eq!(
        create_group(&store, "旅行\u{9}合集").unwrap_err().code(),
        "name_invalid"
    );

    // Names are trimmed before they are compared and stored.
    assert_eq!(create_group(&store, "  夜市  ").unwrap().name, "夜市");
    // A tag and a group of the same name coexist.
    assert_eq!(tag_names(&store).len(), 2);
}

#[test]
fn a_deleted_tag_or_group_stops_matching_and_refuses_further_calls() {
    let (_tmp, store) = seed_known("deleted-dimensions");
    let tag = tag_entries(&store, "灵感", &[key(0), key(1)]).unwrap();
    let group = create_group(&store, "旅行合集").unwrap();
    add_entries_to_group(&store, group.id, &[key(0)]).unwrap();

    // Deleting the tag keeps the entries; the name stops matching.
    delete_tag(&store, tag.id).unwrap();
    assert!(list_tags(&store).unwrap().is_empty());
    assert!(ids(
        &store,
        &LibraryQuery {
            tags: vec!["灵感".to_owned()],
            ..all(50)
        }
    )
    .is_empty());
    assert_eq!(store.query_library(&all(50)).unwrap().total, 6);
    assert!(store.lookup("douyin", "w0").unwrap().is_some());
    assert_eq!(
        untag_entries(&store, tag.id, &[key(0)]).unwrap_err().code(),
        "tag_not_found"
    );

    // Deleting the group keeps the entry; the id stops matching.
    delete_group(&store, group.id).unwrap();
    assert!(list_groups(&store).unwrap().is_empty());
    assert_eq!(
        store
            .query_library(&LibraryQuery {
                group_id: Some(group.id),
                ..all(50)
            })
            .unwrap()
            .total,
        0
    );
    assert!(store.lookup("douyin", "w0").unwrap().is_some());
    assert_eq!(
        add_entries_to_group(&store, group.id, &[key(0)])
            .unwrap_err()
            .code(),
        "group_not_found"
    );
    assert_eq!(
        remove_entries_from_group(&store, group.id, &[key(0)])
            .unwrap_err()
            .code(),
        "group_not_found"
    );
    assert_eq!(
        delete_group(&store, group.id).unwrap_err().code(),
        "group_not_found"
    );
}

#[test]
fn untagging_the_last_assignment_removes_the_tag() {
    let (_tmp, store) = seed_known("auto-prune");
    let tag = tag_entries(&store, "灵感", &[key(0), key(1)]).unwrap();

    // One entry left: the tag stays, with its count.
    untag_entries(&store, tag.id, &[key(0)]).unwrap();
    let tags = list_tags(&store).unwrap();
    assert_eq!(tags.len(), 1);
    assert_eq!(tags[0].id, tag.id);
    assert_eq!(tags[0].entry_count, 1);

    // The last assignment gone: the tag itself is gone.
    untag_entries(&store, tag.id, &[key(1)]).unwrap();
    assert!(list_tags(&store).unwrap().is_empty());
    assert_eq!(
        untag_entries(&store, tag.id, &[key(1)]).unwrap_err().code(),
        "tag_not_found"
    );
    assert_eq!(store.query_library(&all(50)).unwrap().total, 6);
}

#[test]
fn a_tags_every_entry_joins_a_group_in_one_call() {
    // "把某标签批量加入分组" (FR-LB-11): the tag's whole match set becomes
    // the group's members through the same batch call the multi-select
    // uses — no per-entry loop on the UI side.
    let (_tmp, store) = seed_known("tag-into-group");
    tag_entries(&store, "灵感", &[key(0), key(2), key(4)]).unwrap();
    let group = create_group(&store, "灵感合集").unwrap();
    let keys = query_library_keys(
        &store,
        &LibraryQuery {
            tags: vec!["灵感".to_owned()],
            ..all(1)
        },
    )
    .unwrap();
    assert_eq!(keys.len(), 3);
    let updated = add_entries_to_group(&store, group.id, &keys).unwrap();
    assert_eq!(updated.entry_count, 3);
    assert_eq!(
        ids(
            &store,
            &LibraryQuery {
                group_id: Some(group.id),
                ..all(50)
            }
        ),
        vec!["w0", "w2", "w4"]
    );
}

// ---------------------------------------------------------------------------
// Migration 009 — idempotent replay and the upgrade from a pre-organize
// database
// ---------------------------------------------------------------------------

#[test]
fn migration_009_replays_idempotently_and_upgrades_in_place() {
    let base = TempDir::new("migration");
    let db_path = base.path.join("lumicatch.db");
    let root = base.path.join("collections");
    fs::create_dir_all(&root).unwrap();

    // A fresh database carries version 9 and the four tables + two
    // indexes, exactly once.
    let db = Database::open(&db_path).unwrap();
    assert_eq!(db.schema_version().unwrap(), 9);
    let objects = |conn: &rusqlite::Connection| -> Vec<String> {
        let mut statement = conn
            .prepare("SELECT name FROM sqlite_master WHERE name NOT LIKE 'sqlite_%' ORDER BY name")
            .unwrap();
        statement
            .query_map([], |row| row.get::<_, String>(0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap()
    };
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        let names = objects(&conn);
        for expected in [
            "tag",
            "tag_entry",
            "idx_tag_entry_entry",
            "group",
            "group_entry",
            "idx_group_entry_entry",
        ] {
            assert_eq!(
                names.iter().filter(|name| *name == expected).count(),
                1,
                "{expected} exists exactly once"
            );
        }
    }
    drop(db);

    // Reopening applies nothing again.
    let db = Database::open(&db_path).unwrap();
    assert_eq!(db.schema_version().unwrap(), 9);
    drop(db);

    // An entry registered by a pre-organize database (the shape a v8
    // database has: no organize tables). Rewind the schema to that shape
    // with the entry present, then let the runner upgrade in place.
    let store = LibraryStore::new(Database::open(&db_path).unwrap(), root.clone()).unwrap();
    let file = root.join("douyin/a-1/post/w0/w0.mp4");
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, b"video bytes").unwrap();
    store
        .register_work(&RegisterInput {
            platform: "douyin".to_owned(),
            work_id: "w0".to_owned(),
            author_name: "甲作者".to_owned(),
            author_id: Some("a-1".to_owned()),
            title: Some("作品".to_owned()),
            description: None,
            published_at: Some(1_700_000_000),
            media_type: WorkKind::Video,
            mode: Some(ListMode::Post),
            account_id: None,
            run_id: None,
            raw_json: None,
            actual_quality: None,
            watermarked: false,
            files: vec![RegisterFile {
                size: 11,
                path: file,
            }],
        })
        .unwrap();
    drop(store);
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "DROP TABLE tag_entry;
             DROP TABLE tag;
             DROP TABLE group_entry;
             DROP TABLE \"group\";
             DELETE FROM schema_migrations WHERE version = 9;",
        )
        .unwrap();
        assert_eq!(
            conn.query_row("SELECT MAX(version) FROM schema_migrations", [], |row| {
                row.get::<_, i64>(0)
            })
            .unwrap(),
            8,
            "the database is back on the pre-organize shape"
        );
    }

    // The upgrade: the tables return, the version row returns, and the
    // existing entry is exactly where it was — with no tags and no
    // groups, because organizing had never touched it.
    let store = LibraryStore::new(Database::open(&db_path).unwrap(), root).unwrap();
    assert_eq!(store.query_library(&all(10)).unwrap().total, 1);
    let entry = &store.query_library(&all(10)).unwrap().entries[0];
    assert!(entry.tags.is_empty());
    assert!(entry.groups.is_empty());
    assert!(list_tags(&store).unwrap().is_empty());
    assert!(list_groups(&store).unwrap().is_empty());
    // The upgraded schema is usable at once.
    let tag = tag_entries(
        &store,
        "灵感",
        &[EntryKey {
            platform: "douyin".to_owned(),
            work_id: "w0".to_owned(),
        }],
    )
    .unwrap();
    assert_eq!(tag.entry_count, 1);
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let names = objects(&conn);
    assert!(names.contains(&"tag_entry".to_owned()));
}

#[test]
fn describing_a_selection_reports_membership_for_any_keys() {
    // The tag / group dialogs' membership state: any keys — including
    // ones the grid never loaded — answer their tags and groups.
    let (_tmp, store) = seed_known("describe");
    tag_entries(&store, "灵感", &[key(0), key(1)]).unwrap();
    let trips = create_group(&store, "旅行合集").unwrap();
    add_entries_to_group(&store, trips.id, &[key(0)]).unwrap();

    let described = describe_entries(&store, &[key(0), key(5), key(0)]).unwrap();
    // One row per distinct key, in the caller's order.
    assert_eq!(
        described
            .iter()
            .map(|row| row.work_id.as_str())
            .collect::<Vec<_>>(),
        vec!["w0", "w5"]
    );
    assert_eq!(described[0].platform, "douyin");
    assert_eq!(described[0].tags, vec!["灵感".to_owned()]);
    assert_eq!(described[0].groups, vec![trips.id]);
    // An entry with neither dimension answers empty, not absent.
    assert!(described[1].tags.is_empty());
    assert!(described[1].groups.is_empty());

    // The browse rows and the description agree on the same entry.
    let page = store.query_library(&all(50)).unwrap();
    let row = page
        .entries
        .iter()
        .find(|entry| entry.work_id == "w0")
        .unwrap();
    assert_eq!(row.tags, described[0].tags);
    assert_eq!(row.groups, described[0].groups);
}

// ---------------------------------------------------------------------------
// The browse rows carry their organize dimensions
// ---------------------------------------------------------------------------

#[test]
fn browse_rows_carry_their_tags_and_groups() {
    let (_tmp, store) = seed_known("dto-dimensions");
    tag_entries(&store, "灵感", &[key(0), key(1)]).unwrap();
    tag_entries(&store, "教程", &[key(0)]).unwrap();
    let trips = create_group(&store, "旅行合集").unwrap();
    let guides = create_group(&store, "教程").unwrap();
    add_entries_to_group(&store, trips.id, &[key(0)]).unwrap();
    add_entries_to_group(&store, guides.id, &[key(0)]).unwrap();

    let page = store.query_library(&all(50)).unwrap();
    let row = page.entries.iter().find(|e| e.work_id == "w0").unwrap();
    // Sorted, whatever order the aggregation yielded.
    assert_eq!(row.tags, vec!["教程".to_owned(), "灵感".to_owned()]);
    let mut member_of = row.groups.clone();
    member_of.sort_unstable();
    let mut expected = vec![trips.id, guides.id];
    expected.sort_unstable();
    assert_eq!(member_of, expected);

    let row = page.entries.iter().find(|e| e.work_id == "w1").unwrap();
    assert_eq!(row.tags, vec!["灵感".to_owned()]);
    assert!(row.groups.is_empty());

    let row = page.entries.iter().find(|e| e.work_id == "w5").unwrap();
    assert!(row.tags.is_empty());
    assert!(row.groups.is_empty());

    // The listing counts are the live ones.
    let tags = list_tags(&store).unwrap();
    assert_eq!(
        tags.iter()
            .map(|tag| (tag.name.as_str(), tag.entry_count))
            .collect::<Vec<_>>(),
        vec![("教程", 1), ("灵感", 2)]
    );
}
