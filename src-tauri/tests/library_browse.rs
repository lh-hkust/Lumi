//! Library browse/query suite (T 2.8 / FR-LB-04 + FR-LB-05).
//!
//! Fully offline: an in-memory SQLite store plus a temp library root
//! with real (tiny) files, seeded through the real `register_work`
//! contract — the browse queries then run against exactly the truth the
//! registration path wrote (INV-LIB-05 order, sizes verified).
//!
//! Cover the two FRs' automatic acceptance scenarios:
//!
//! * **FR-LB-04-A1** — platform + mode filter: exact result set, exact
//!   total count, and the <100ms budget, measured (the same measurement
//!   backs the 1000-entry N1 below).
//! * **FR-LB-05-N1** — 1000-entry fixture + a hit keyword: the full
//!   match set returns in one query, ≤100ms.
//! * **FR-LB-05-A1** — a no-hit keyword answers an empty page with
//!   total 0 and no error (the UI's empty-guidance state's data basis).
//! * Supplementation (阶段包 T 2.8): filters AND search stack with a
//!   correct count; the offset pagination walks every entry exactly
//!   once; the order is 最近添加 (newest registration first).

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use lumicatch_lib::storage::database::Database;
use lumicatch_lib::storage::library::{
    LibraryQuery, LibraryStore, RegisterFile, RegisterInput, LIBRARY_QUERY_MAX_LIMIT,
};
use lumicatch_lib::storage::naming::{ListMode, WorkKind};

/// The FR-LB-04-A1 / FR-LB-05-N1 response budget (NFR-FLW-01/03): the
/// Rust query side must answer inside this; the frontend adds no
/// full-list recompute on top.
const RESPONSE_BUDGET: Duration = Duration::from_millis(100);

/// Unique temp directory guard (the `library_storage` suite's pattern).
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "lumicatch-t28-{}-{}-{}",
            label,
            std::process::id(),
            COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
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

static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// A fresh in-memory store over a temp library root.
fn store_in(label: &str) -> (TempDir, LibraryStore) {
    let tmp = TempDir::new(label);
    let store = LibraryStore::new(Database::open_in_memory().unwrap(), tmp.path.clone()).unwrap();
    (tmp, store)
}

/// One seeded registration's spec (the fixture row).
struct Spec {
    platform: &'static str,
    author_id: &'static str,
    author_name: &'static str,
    mode: Option<ListMode>,
    media_type: WorkKind,
    title: Option<&'static str>,
    description: Option<&'static str>,
}

/// Registers one spec (work id `w{index}`, one 16-byte file under
/// `fixture/{author}/{mode}/w{index}/video.mp4`) — the real path, so the
/// store's file verification runs too.
fn register_spec(root: &Path, store: &LibraryStore, index: usize, spec: &Spec) {
    let mode_dir = spec.mode.map(|mode| mode.code()).unwrap_or("post");
    let relative = format!(
        "fixture/{}_{}-{}/{}/w{}/video.mp4",
        spec.author_name, index, spec.author_id, mode_dir, index
    );
    let path = root.join(&relative);
    fs::create_dir_all(path.parent().expect("work files have a parent")).unwrap();
    fs::write(&path, b"fixture video bytes").unwrap();
    let size = fs::metadata(&path).unwrap().len();
    let input = RegisterInput {
        platform: spec.platform.to_owned(),
        work_id: format!("w{index}"),
        author_name: spec.author_name.to_owned(),
        author_id: Some(spec.author_id.to_owned()),
        title: spec.title.map(str::to_owned),
        description: spec.description.map(str::to_owned),
        published_at: Some(1_700_000_000 + index as i64),
        media_type: spec.media_type,
        mode: spec.mode,
        account_id: None,
        run_id: None,
        raw_json: None,
        actual_quality: None,
        watermarked: false,
        files: vec![RegisterFile { path, size }],
    };
    store.register_work(&input).expect("the fixture registers");
}

/// The small known set the exact-count assertions read off.
///
/// ```text
/// #  platform  author        mode     type           title          description
/// 0  douyin    author-a  甲作者  post     video          旅行日记一      海边的风
/// 1  douyin    author-a  甲作者  post     video          旅行日记二      山间的雾
/// 2  douyin    author-b  乙作者  like     image_gallery  城市漫步        街角的猫
/// 3  tiktok    author-c  丙作者  collect  video          City walk     downtown
/// 4  tiktok    author-c  丙作者  post     image          烹饪教程        三分钟汤面
/// 5  douyin    author-b  乙作者  post     video          海边教程        旅行准备清单
/// ```
const KNOWN: &[Spec] = &[
    Spec {
        platform: "douyin",
        author_id: "author-a",
        author_name: "甲作者",
        mode: Some(ListMode::Post),
        media_type: WorkKind::Video,
        title: Some("旅行日记一"),
        description: Some("海边的风"),
    },
    Spec {
        platform: "douyin",
        author_id: "author-a",
        author_name: "甲作者",
        mode: Some(ListMode::Post),
        media_type: WorkKind::Video,
        title: Some("旅行日记二"),
        description: Some("山间的雾"),
    },
    Spec {
        platform: "douyin",
        author_id: "author-b",
        author_name: "乙作者",
        mode: Some(ListMode::Like),
        media_type: WorkKind::ImageGallery,
        title: Some("城市漫步"),
        description: Some("街角的猫"),
    },
    Spec {
        platform: "tiktok",
        author_id: "author-c",
        author_name: "丙作者",
        mode: Some(ListMode::Collect),
        media_type: WorkKind::Video,
        title: Some("City walk"),
        description: Some("downtown"),
    },
    Spec {
        platform: "tiktok",
        author_id: "author-c",
        author_name: "丙作者",
        mode: Some(ListMode::Post),
        media_type: WorkKind::Image,
        title: Some("烹饪教程"),
        description: Some("三分钟汤面"),
    },
    Spec {
        platform: "douyin",
        author_id: "author-b",
        author_name: "乙作者",
        mode: Some(ListMode::Post),
        media_type: WorkKind::Video,
        title: Some("海边教程"),
        description: Some("旅行准备清单"),
    },
];

/// Seeds the known set, returns the store.
fn seed_known(label: &str) -> (TempDir, LibraryStore) {
    let (tmp, store) = store_in(label);
    for (index, spec) in KNOWN.iter().enumerate() {
        register_spec(&tmp.path, &store, index, spec);
    }
    (tmp, store)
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

// ---------------------------------------------------------------------------
// FR-LB-04-A1 — platform + mode filter: exact set, exact count, <100ms
// ---------------------------------------------------------------------------

#[test]
fn platform_and_mode_filter_returns_the_exact_set_under_budget() {
    let (tmp, store) = seed_known("filter-a1");

    let start = Instant::now();
    let page = store
        .query_library(&LibraryQuery {
            platform: Some("douyin".to_owned()),
            mode: Some("post".to_owned()),
            ..all(50)
        })
        .unwrap();
    let elapsed = start.elapsed();

    // The exact set: douyin + post = w0, w1, w5 — no tiktok, no like.
    let mut ids: Vec<&str> = page.entries.iter().map(|e| e.work_id.as_str()).collect();
    ids.sort();
    assert_eq!(ids, vec!["w0", "w1", "w5"]);
    // The exact count (the result counter runs off `total`, not the page).
    assert_eq!(page.total, 3);
    // The filter fields are what the DTO reported.
    for entry in &page.entries {
        assert_eq!(entry.platform, "douyin");
        assert_eq!(entry.mode.as_deref(), Some("post"));
    }
    // FR-LB-04-A1's <100ms response budget (measured; typically ~1ms).
    assert!(
        elapsed < RESPONSE_BUDGET,
        "filter query took {elapsed:?}, over the {RESPONSE_BUDGET:?} budget"
    );
    drop(tmp);
}

#[test]
fn unknown_filter_code_matches_nothing() {
    // A code the library cannot satisfy answers an empty result, not an
    // error — the correct answer for a filter nothing carries.
    let (tmp, store) = seed_known("filter-unknown");
    let page = store
        .query_library(&LibraryQuery {
            mode: Some("bookmark".to_owned()),
            ..all(50)
        })
        .unwrap();
    assert_eq!(page.total, 0);
    assert!(page.entries.is_empty());
    drop(tmp);
}

// ---------------------------------------------------------------------------
// FR-LB-05 — search: title / author / description, stacking, no-hit
// ---------------------------------------------------------------------------

#[test]
fn search_matches_title_author_and_description() {
    let (tmp, store) = seed_known("search-fields");

    // 标题: "旅行" hits the two 旅行日记 titles + the 海边教程 whose
    // description carries 旅行? No — title-only here: w0, w1.
    let by_title = store
        .query_library(&LibraryQuery {
            search: Some("旅行".to_owned()),
            ..all(50)
        })
        .unwrap();
    let mut ids: Vec<&str> = by_title
        .entries
        .iter()
        .map(|e| e.work_id.as_str())
        .collect();
    ids.sort();
    assert_eq!(ids, vec!["w0", "w1", "w5"]); // w5: description 旅行准备清单
    assert_eq!(by_title.total, 3);

    // 作者昵称: "乙作者" hits w2 + w5.
    let by_author = store
        .query_library(&LibraryQuery {
            search: Some("乙作者".to_owned()),
            ..all(50)
        })
        .unwrap();
    let mut ids: Vec<&str> = by_author
        .entries
        .iter()
        .map(|e| e.work_id.as_str())
        .collect();
    ids.sort();
    assert_eq!(ids, vec!["w2", "w5"]);

    // 描述: "downtown" (English, case-insensitive per SQLite LIKE).
    let by_description = store
        .query_library(&LibraryQuery {
            search: Some("DOWNTOWN".to_owned()),
            ..all(50)
        })
        .unwrap();
    assert_eq!(by_description.total, 1);
    assert_eq!(by_description.entries[0].work_id, "w3");
    drop(tmp);
}

#[test]
fn search_stacks_with_filters_with_exact_counts() {
    // 阶段包 supplement: 筛选与搜索可叠加、结果计数正确.
    let (tmp, store) = seed_known("search-stack");

    // tiktok + "教程" → w4 only (烹饪教程).
    let page = store
        .query_library(&LibraryQuery {
            platform: Some("tiktok".to_owned()),
            search: Some("教程".to_owned()),
            ..all(50)
        })
        .unwrap();
    assert_eq!(page.total, 1);
    assert_eq!(page.entries[0].work_id, "w4");

    // author-b + post + "旅行" → w5 only (like-mode w2 excluded by mode).
    let page = store
        .query_library(&LibraryQuery {
            author_id: Some("author-b".to_owned()),
            mode: Some("post".to_owned()),
            search: Some("旅行".to_owned()),
            ..all(50)
        })
        .unwrap();
    assert_eq!(page.total, 1);
    assert_eq!(page.entries[0].work_id, "w5");
    drop(tmp);
}

#[test]
fn like_metacharacters_match_literally() {
    // A keyword holding LIKE's metacharacters must match itself, not
    // everything (the ESCAPE clause).
    let (tmp, store) = seed_known("like-escape");
    let page = store
        .query_library(&LibraryQuery {
            search: Some("100%".to_owned()),
            ..all(50)
        })
        .unwrap();
    assert_eq!(page.total, 0);
    let page = store
        .query_library(&LibraryQuery {
            search: Some("作者_".to_owned()),
            ..all(50)
        })
        .unwrap();
    assert_eq!(page.total, 0, "the underscore must not act as a wildcard");
    drop(tmp);
}

#[test]
fn no_hit_keyword_answers_empty_without_error() {
    // FR-LB-05-A1's data basis: the empty-guidance state.
    let (tmp, store) = seed_known("search-no-hit");
    let page = store
        .query_library(&LibraryQuery {
            search: Some("不存在的关键词".to_owned()),
            ..all(50)
        })
        .unwrap();
    assert_eq!(page.total, 0);
    assert!(page.entries.is_empty());
    drop(tmp);
}

// ---------------------------------------------------------------------------
// Ordering + pagination + sanitization
// ---------------------------------------------------------------------------

#[test]
fn entries_list_most_recent_registration_first() {
    // 最近添加 (IA §3): the newest registration is first.
    let (tmp, store) = seed_known("order-recent");
    let page = store.query_library(&all(50)).unwrap();
    let ids: Vec<&str> = page.entries.iter().map(|e| e.work_id.as_str()).collect();
    assert_eq!(ids, vec!["w5", "w4", "w3", "w2", "w1", "w0"]);
    drop(tmp);
}

#[test]
fn pagination_walks_every_entry_exactly_once() {
    let (tmp, store) = seed_known("pagination");

    // The 6 known entries in pages of 2.
    let mut seen: Vec<String> = Vec::new();
    for offset in [0, 2, 4] {
        let page = store
            .query_library(&LibraryQuery {
                offset,
                limit: 2,
                ..all(2)
            })
            .unwrap();
        assert_eq!(page.total, 6, "the count is the filter's, not the page's");
        for entry in page.entries {
            seen.push(entry.work_id.clone());
        }
    }
    // The tail page beyond the end is empty but still counts 6.
    let tail = store
        .query_library(&LibraryQuery {
            offset: 6,
            limit: 2,
            ..all(2)
        })
        .unwrap();
    assert!(tail.entries.is_empty());
    assert_eq!(tail.total, 6);

    seen.sort();
    assert_eq!(
        seen,
        vec!["w0", "w1", "w2", "w3", "w4", "w5"],
        "every entry exactly once across the pages"
    );
    drop(tmp);
}

#[test]
fn query_sanitization_normalizes_blanks_and_bounds() {
    let (tmp, store) = seed_known("sanitize");

    // Blank filters/search mean "no filter" (still 6), not a 0-match.
    let page = store
        .query_library(&LibraryQuery {
            platform: Some("   ".to_owned()),
            search: Some("".to_owned()),
            ..all(50)
        })
        .unwrap();
    assert_eq!(page.total, 6);

    // limit 0 clamps to 1, a negative offset floors at 0, an oversized
    // limit clamps at the stride cap.
    let page = store
        .query_library(&LibraryQuery {
            offset: -5,
            limit: 0,
            ..all(0)
        })
        .unwrap();
    assert_eq!(page.limit, 1);
    assert_eq!(page.offset, 0);
    assert_eq!(page.entries.len(), 1);
    let page = store.query_library(&all(i64::MAX)).unwrap();
    assert_eq!(page.limit, LIBRARY_QUERY_MAX_LIMIT);
    drop(tmp);
}

// ---------------------------------------------------------------------------
// Facets
// ---------------------------------------------------------------------------

#[test]
fn facets_list_distinct_platforms_and_authors() {
    let (tmp, store) = seed_known("facets");
    let facets = store.library_facets().unwrap();

    assert_eq!(
        facets.platforms,
        vec!["douyin".to_owned(), "tiktok".to_owned()]
    );
    // Ascending by display name — SQLite's UTF-8 byte order: 丙(4E19) <
    // 乙(4E59) < 甲(7532).
    assert_eq!(
        facets
            .authors
            .iter()
            .map(|facet| facet.author_id.as_str())
            .collect::<Vec<_>>(),
        vec!["author-c", "author-b", "author-a"]
    );
    assert!(facets
        .authors
        .iter()
        .any(|facet| facet.author_id == "author-b" && facet.author_name == "乙作者"));
    drop(tmp);
}

// ---------------------------------------------------------------------------
// FR-LB-05-N1 / FR-LB-04-N1 — the 1000-entry fixture + the ≤100ms budget
// ---------------------------------------------------------------------------

/// The 1000-entry deterministic set:
///
/// * platform: `tiktok` every third entry, else `douyin`;
/// * 8 authors cycling (`author-0`..`author-7`, names 作者零..);
/// * modes cycling post/like/collect; types cycling video/image_gallery;
/// * titles cycling 旅行/城市/教程 themes with the index; descriptions
///   plain; every 20th entry (exactly 50) carries the distinctive
///   keyword `海雾灯塔` in its description.
fn seed_thousand(store: &LibraryStore, root: &Path) {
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
    const TITLE_THEMES: [&str; 3] = ["旅行见闻", "城市漫步", "教程分享"];
    for index in 0..1000 {
        let platform = if index % 3 == 0 { "tiktok" } else { "douyin" };
        let (author_id, author_name) = AUTHORS[index % 8];
        let description = if index % 20 == 0 {
            Some("海雾灯塔下的长曝光笔记")
        } else {
            Some("一条普通的收藏描述")
        };
        register_spec(
            root,
            store,
            index,
            &Spec {
                platform,
                author_id,
                author_name,
                mode: Some(MODES[index % 3]),
                media_type: if index % 2 == 0 {
                    WorkKind::Video
                } else {
                    WorkKind::ImageGallery
                },
                title: Some(TITLE_THEMES[index % 3]),
                description,
            },
        );
    }
}

#[test]
fn thousand_entry_search_returns_the_full_match_set_under_budget() {
    // FR-LB-05-N1: 1000 entries + a hit keyword → the full match set in
    // one query, ≤100ms (measured on the real query call).
    let (tmp, store) = store_in("n1-search");
    seed_thousand(&store, &tmp.path);

    let start = Instant::now();
    let page = store
        .query_library(&LibraryQuery {
            search: Some("海雾灯塔".to_owned()),
            limit: 200,
            ..all(200)
        })
        .unwrap();
    let elapsed = start.elapsed();

    assert_eq!(page.total, 50, "exactly the 50 keyword carriers");
    assert_eq!(
        page.entries.len(),
        50,
        "the full match set returns in one page (N1: 全量匹配)"
    );
    assert!(page.entries.iter().all(|entry| entry
        .description
        .as_deref()
        .is_some_and(|desc| desc.contains("海雾灯塔"))));
    assert!(
        elapsed < RESPONSE_BUDGET,
        "search over 1000 entries took {elapsed:?}, over the {RESPONSE_BUDGET:?} budget"
    );
    drop(tmp);
}

#[test]
fn thousand_entry_filter_and_count_stay_under_budget() {
    // FR-LB-04-N1's data side + the count correctness at scale:
    // douyin + like = every entry with index%3==1 → 333 rows (i%3==0 is
    // the 334-strong tiktok third; the other two thirds hold 333 each).
    let (tmp, store) = store_in("n1-filter");
    seed_thousand(&store, &tmp.path);

    let start = Instant::now();
    let page = store
        .query_library(&LibraryQuery {
            platform: Some("douyin".to_owned()),
            mode: Some("like".to_owned()),
            limit: 60,
            ..all(60)
        })
        .unwrap();
    let elapsed = start.elapsed();

    assert_eq!(page.total, 333);
    assert_eq!(page.entries.len(), 60, "the requested page slice");
    for entry in &page.entries {
        assert_eq!(entry.platform, "douyin");
        assert_eq!(entry.mode.as_deref(), Some("like"));
    }
    assert!(
        elapsed < RESPONSE_BUDGET,
        "filter over 1000 entries took {elapsed:?}, over the {RESPONSE_BUDGET:?} budget"
    );
    drop(tmp);
}

#[test]
fn empty_library_answers_zero_total_and_facets() {
    // The first-run empty state's data basis (空态引导).
    let (tmp, store) = store_in("empty");
    let page = store.query_library(&all(60)).unwrap();
    assert_eq!(page.total, 0);
    assert!(page.entries.is_empty());
    let facets = store.library_facets().unwrap();
    assert!(facets.platforms.is_empty());
    assert!(facets.authors.is_empty());
    drop(tmp);
}

#[test]
fn file_guard_admits_inside_reads_and_refuses_oversize() {
    // The thumbnail lane's two guards: the INV-LIB-02 boundary (a path
    // resolving outside the root is refused) and the size cap (an
    // admitted file over the cap answers a readable refusal, not bytes).
    let (tmp, store) = seed_known("guard");
    let root = tmp.path.clone();

    // Inside: w0's file reads back exactly.
    let entry = store.lookup("douyin", "w0").unwrap().unwrap();
    let guard = store.open_file_guard(&entry.files[0].path).unwrap();
    let bytes = guard.read_capped(1024).unwrap();
    assert_eq!(bytes, b"fixture video bytes".to_vec());

    // Boundary: a file that exists outside the root.
    let outside = root.parent().unwrap().join("t28-outside.jpg");
    fs::write(&outside, b"outside").unwrap();
    let error = store.open_file_guard("../t28-outside.jpg").unwrap_err();
    assert!(matches!(
        error,
        lumicatch_lib::storage::library::LibraryError::FileOutsideRoot { .. }
    ));
    let _ = fs::remove_file(&outside);

    // Cap: a 17-byte file against a 16-byte cap.
    let error = guard.read_capped(16).unwrap_err();
    assert!(matches!(
        error,
        lumicatch_lib::storage::library::LibraryError::FileTooLarge { .. }
    ));
    drop(tmp);
}
