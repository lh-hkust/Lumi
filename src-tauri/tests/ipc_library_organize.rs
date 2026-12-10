//! IPC-level tests for the library organize commands (T U.17a).
//!
//! The `#[tauri::command]` wrappers themselves are exercised — direct
//! call against tauri's mock runtime, no WebView involved (the
//! `ipc_library` suite's pattern): the mock app manages an in-memory
//! `Arc<LibraryStore>` over a temp root, `tauri::async_runtime::block_on`
//! drives each command future. The store side's own behavior is pinned
//! in `library_organize`; this suite pins the command surface: the DTO
//! shapes crossing the boundary (the frontend normalizers' contract),
//! the stable error codes a refusal answers with, and the
//! `spawn_blocking` plumbing of every command.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use lumicatch_lib::storage::database::Database;
use lumicatch_lib::storage::library::{LibraryQuery, LibraryStore, RegisterFile, RegisterInput};
use lumicatch_lib::storage::naming::{ListMode, WorkKind};
use lumicatch_lib::storage::organize::EntryKey;
use lumicatch_lib::ui::library::query_library;
use lumicatch_lib::ui::organize::{
    add_library_entries_to_group, create_library_group, delete_library_group, delete_library_tag,
    describe_library_entries, list_library_groups, list_library_tags, query_library_keys,
    remove_library_entries_from_group, rename_library_group, rename_library_tag,
    tag_library_entries, untag_library_entries,
};
use tauri::Manager;

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// Unique scratch directory guard (the sibling suites' pattern).
struct TempRoot {
    base: PathBuf,
}

impl TempRoot {
    fn new(label: &str) -> Self {
        let base = std::env::temp_dir().join(format!(
            "lumicatch-ipc-organize-{}-{}-{}",
            label,
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed),
        ));
        fs::create_dir_all(&base).expect("create the scratch directory");
        Self { base }
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

/// Registers one entry `w{index}` with one real file under the root.
fn register(store: &LibraryStore, root: &std::path::Path, index: usize) {
    let path = root.join(format!("douyin/a-1/post/w{index}/w{index}.mp4"));
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, b"video bytes").unwrap();
    store
        .register_work(&RegisterInput {
            platform: "douyin".to_owned(),
            work_id: format!("w{index}"),
            author_name: "甲作者".to_owned(),
            author_id: Some("a-1".to_owned()),
            title: Some(format!("作品 {index}")),
            description: None,
            published_at: Some(1_700_000_000 + index as i64),
            media_type: WorkKind::Video,
            mode: Some(ListMode::Post),
            account_id: None,
            run_id: None,
            raw_json: None,
            actual_quality: None,
            watermarked: false,
            files: vec![RegisterFile { size: 11, path }],
        })
        .expect("the fixture registers");
}

/// The mock app managing an in-memory store over a temp root with three
/// entries; answers the app handle and the directory guard.
fn app_with_library(label: &str) -> (tauri::AppHandle<tauri::test::MockRuntime>, TempRoot) {
    let tmp = TempRoot::new(label);
    let root = tmp.base.join("collections");
    fs::create_dir_all(&root).unwrap();
    let store = LibraryStore::new(Database::open_in_memory().unwrap(), root.clone()).unwrap();
    for index in 0..3 {
        register(&store, &root, index);
    }
    let app = tauri::test::mock_app();
    app.manage(Arc::new(store));
    (app.handle().clone(), tmp)
}

/// The key of entry `w{index}`.
fn key(index: usize) -> EntryKey {
    EntryKey {
        platform: "douyin".to_owned(),
        work_id: format!("w{index}"),
    }
}

/// A query over no filters.
fn all() -> LibraryQuery {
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
        limit: 60,
    }
}

#[test]
fn ipc_organize_round_trip_crosses_the_boundary() {
    let (app, _tmp) = app_with_library("round-trip");

    // An organized library starts empty on both dimensions.
    assert!(
        tauri::async_runtime::block_on(list_library_tags(app.clone()))
            .unwrap()
            .is_empty()
    );
    assert!(
        tauri::async_runtime::block_on(list_library_groups(app.clone()))
            .unwrap()
            .is_empty()
    );

    // Tagging answers the tag DTO — the frontend normalizer's shape.
    let tag = tauri::async_runtime::block_on(tag_library_entries(
        app.clone(),
        "灵感".to_owned(),
        vec![key(0), key(2)],
    ))
    .unwrap();
    assert_eq!(tag.name, "灵感");
    assert_eq!(tag.entry_count, 2);
    let json = serde_json::to_value(&tag).unwrap();
    assert_eq!(json["name"], "灵感");
    assert_eq!(json["entry_count"], 2);
    assert!(json["id"].is_i64());

    // The browse query carries the tag filter across, and the rows carry
    // their tags.
    let page = tauri::async_runtime::block_on(query_library(
        app.clone(),
        LibraryQuery {
            tags: vec!["灵感".to_owned()],
            tag_match: Some("any".to_owned()),
            ..all()
        },
    ))
    .unwrap();
    assert_eq!(page.total, 2);
    assert!(page
        .entries
        .iter()
        .all(|entry| entry.tags == vec!["灵感".to_owned()]));

    // The membership description crosses the boundary per key (the
    // dialogs' toggle state), in the caller's order.
    let described =
        tauri::async_runtime::block_on(describe_library_entries(app.clone(), vec![key(2), key(1)]))
            .unwrap();
    assert_eq!(described.len(), 2);
    assert_eq!(described[0].work_id, "w2");
    assert_eq!(described[0].tags, vec!["灵感".to_owned()]);
    assert!(described[1].tags.is_empty());
    assert_eq!(
        serde_json::to_value(&described[0]).unwrap()["tags"][0],
        "灵感"
    );

    // Groups: create → add → browse → rename → remove → delete.
    let group =
        tauri::async_runtime::block_on(create_library_group(app.clone(), "旅行合集".to_owned()))
            .unwrap();
    assert_eq!(group.entry_count, 0);
    assert_eq!(serde_json::to_value(&group).unwrap()["name"], "旅行合集");
    let group = tauri::async_runtime::block_on(add_library_entries_to_group(
        app.clone(),
        group.id,
        vec![key(1), key(2)],
    ))
    .unwrap();
    assert_eq!(group.entry_count, 2);

    let page = tauri::async_runtime::block_on(query_library(
        app.clone(),
        LibraryQuery {
            group_id: Some(group.id),
            ..all()
        },
    ))
    .unwrap();
    assert_eq!(page.total, 2);
    assert!(page
        .entries
        .iter()
        .all(|entry| entry.groups == vec![group.id]));

    let renamed = tauri::async_runtime::block_on(rename_library_group(
        app.clone(),
        group.id,
        "旅行".to_owned(),
    ))
    .unwrap();
    assert_eq!(renamed.name, "旅行");
    assert_eq!(renamed.entry_count, 2);

    let group = tauri::async_runtime::block_on(remove_library_entries_from_group(
        app.clone(),
        group.id,
        vec![key(1)],
    ))
    .unwrap();
    assert_eq!(group.entry_count, 1);

    let keys = tauri::async_runtime::block_on(query_library_keys(
        app.clone(),
        LibraryQuery {
            group_id: Some(group.id),
            ..all()
        },
    ))
    .unwrap();
    assert_eq!(keys, vec![key(2)]);

    tauri::async_runtime::block_on(delete_library_group(app.clone(), group.id)).unwrap();
    assert!(
        tauri::async_runtime::block_on(list_library_groups(app.clone()))
            .unwrap()
            .is_empty()
    );

    // Tags: rename → untag → delete; the entries survive everything.
    let renamed =
        tauri::async_runtime::block_on(rename_library_tag(app.clone(), tag.id, "参考".to_owned()))
            .unwrap();
    assert_eq!(renamed.name, "参考");
    tauri::async_runtime::block_on(untag_library_entries(app.clone(), tag.id, vec![key(0)]))
        .unwrap();
    let tags = tauri::async_runtime::block_on(list_library_tags(app.clone())).unwrap();
    assert_eq!(tags.len(), 1);
    assert_eq!(tags[0].entry_count, 1);
    tauri::async_runtime::block_on(delete_library_tag(app.clone(), tag.id)).unwrap();
    assert!(
        tauri::async_runtime::block_on(list_library_tags(app.clone()))
            .unwrap()
            .is_empty()
    );

    let page = tauri::async_runtime::block_on(query_library(app.clone(), all())).unwrap();
    assert_eq!(page.total, 3, "every entry survives the whole round");
    assert!(page
        .entries
        .iter()
        .all(|entry| entry.tags.is_empty() && entry.groups.is_empty()));
}

#[test]
fn ipc_stale_entry_answers_the_stable_code() {
    let (app, _tmp) = app_with_library("stale");
    let stale = EntryKey {
        platform: "douyin".to_owned(),
        work_id: "w-missing".to_owned(),
    };
    let error = tauri::async_runtime::block_on(tag_library_entries(
        app.clone(),
        "灵感".to_owned(),
        vec![stale],
    ))
    .expect_err("a stale key must be refused");
    // The code the UI maps its copy from; the message carries the chain.
    assert_eq!(error.code, "entry_not_found");
    assert!(
        error.message.contains("w-missing"),
        "the log side names the key: {}",
        error.message
    );
    // Nothing was applied.
    assert!(
        tauri::async_runtime::block_on(list_library_tags(app.clone()))
            .unwrap()
            .is_empty()
    );
}

#[test]
fn ipc_name_refusals_answer_their_codes() {
    let (app, _tmp) = app_with_library("names");
    tauri::async_runtime::block_on(tag_library_entries(
        app.clone(),
        "灵感".to_owned(),
        vec![key(0)],
    ))
    .unwrap();
    let other = tauri::async_runtime::block_on(tag_library_entries(
        app.clone(),
        "教程".to_owned(),
        vec![key(1)],
    ))
    .unwrap();

    // Rename onto an existing name.
    let error = tauri::async_runtime::block_on(rename_library_tag(
        app.clone(),
        other.id,
        "灵感".to_owned(),
    ))
    .expect_err("a duplicate name must be refused");
    assert_eq!(error.code, "name_taken");

    // The other name rules and the empty selection.
    let error = tauri::async_runtime::block_on(create_library_group(app.clone(), "  ".to_owned()))
        .expect_err("a blank name must be refused");
    assert_eq!(error.code, "name_empty");
    let error = tauri::async_runtime::block_on(create_library_group(app.clone(), "x".repeat(65)))
        .expect_err("an oversized name must be refused");
    assert_eq!(error.code, "name_too_long");
    let error = tauri::async_runtime::block_on(tag_library_entries(
        app.clone(),
        "灵感".to_owned(),
        Vec::new(),
    ))
    .expect_err("an empty selection must be refused");
    assert_eq!(error.code, "empty_selection");

    // Unknown ids.
    let error = tauri::async_runtime::block_on(delete_library_tag(app.clone(), 424_242))
        .expect_err("an unknown tag must be refused");
    assert_eq!(error.code, "tag_not_found");
    let error = tauri::async_runtime::block_on(delete_library_group(app.clone(), 424_242))
        .expect_err("an unknown group must be refused");
    assert_eq!(error.code, "group_not_found");
}
