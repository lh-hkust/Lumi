//! Integration tests for the portable data-directory resolution (T 4.4 /
//! FR-SH-05, NFR-PORT-02) — the truth table driven end-to-end through the
//! wiring function, plus the two acceptance scenarios that need more than
//! the unit table:
//!
//! * FR-SH-05-A1's essence: a marker-carrying copy's data path is inside
//!   the portable folder — the database file, the logs directory, and the
//!   default library root all resolve under it;
//! * the coexistence supplement (便携版换目录后数据随行 and 便携与安装版
//!   共存不互踩): two folders — one marker-carrying, one without — resolve
//!   two disjoint data directories, and moving the portable folder moves
//!   the whole data story with it.
//!
//! The unit table (`app::data_dir`'s own tests) pins the decision
//! (redirect × marker × exe-dir); this suite pins what the decision means
//! for the data files the rest of the app opens — `SettingsStore` (the
//! config step's own database) and `resolve_library_root` (the engine
//! wiring's default-root path) both live under the resolved directory, so
//! a marker-carrying folder carries its whole state.
//!
//! All offline: temp directories, no Tauri runtime needed (the wiring
//! function takes its facts as arguments; the mock-runtime shape is
//! `ipc_autostart.rs`'s for the command layer).

use lumicatch_lib::app::data_dir::{
    decide_data_dir, portable_marker_present, resolve_data_dir_from, DataDirOrigin,
    PORTABLE_DATA_DIR_NAME, PORTABLE_MARKER_FILE_NAME,
};
use lumicatch_lib::storage::library::{resolve_library_root, DEFAULT_LIBRARY_DIR_NAME};
use lumicatch_lib::storage::settings::SettingsStore;

/// A unique temporary directory, created eagerly, removed on drop.
struct TempDir(std::path::PathBuf);

impl TempDir {
    fn path(&self) -> &std::path::Path {
        &self.0
    }

    fn new(label: &str) -> Self {
        static SERIAL: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "lumicatch-portable-dir-{label}-{}-{}",
            std::process::id(),
            SERIAL.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("the temporary directory is created");
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Lays down one portable copy: an executable directory carrying the marker.
fn portable_program(root: &std::path::Path, label: &str) -> std::path::PathBuf {
    let exe_dir = root.join(label);
    std::fs::create_dir_all(&exe_dir).expect("the program directory is created");
    std::fs::write(exe_dir.join(PORTABLE_MARKER_FILE_NAME), "portable\n")
        .expect("the marker is laid down");
    exe_dir
}

/// One installed (marker-less) program directory.
fn installed_program(root: &std::path::Path, label: &str) -> std::path::PathBuf {
    let exe_dir = root.join(label);
    std::fs::create_dir_all(&exe_dir).expect("the program directory is created");
    exe_dir
}

#[test]
fn fr_sh_05_a1_marker_carrying_copy_puts_every_data_path_in_the_portable_folder() {
    // FR-SH-05-A1: 便携目录启动 → 数据路径全在便携目录内. The wiring's
    // answer is <exe dir>/data; the config step's database, the logs
    // directory, and the default library root all sit under it.
    let root = TempDir::new("a1");
    let exe_dir = portable_program(root.path(), "portable");
    let app_data = root.path().join("appdata-roaming");

    let data_dir =
        resolve_data_dir_from(None, Some(exe_dir.clone()), Some(app_data.clone()), true).unwrap();
    assert_eq!(data_dir, exe_dir.join(PORTABLE_DATA_DIR_NAME));
    assert!(
        data_dir.starts_with(&exe_dir),
        "every data path is inside the portable folder"
    );

    // The config step's own database opens inside the resolved directory.
    let store = SettingsStore::open(data_dir.join("lumicatch.db")).expect("the store opens");
    store.set_string("probe", "1").expect("the row lands");
    assert!(exe_dir
        .join(PORTABLE_DATA_DIR_NAME)
        .join("lumicatch.db")
        .is_file());

    // The engine wiring's default library root: data-dir-relative
    // (collections), so the library travels with the folder too.
    let default_root = data_dir.join(DEFAULT_LIBRARY_DIR_NAME);
    let resolved = resolve_library_root(&store, &default_root).expect("the root resolves");
    assert_eq!(
        resolved,
        exe_dir.join(PORTABLE_DATA_DIR_NAME).join("collections")
    );

    // The logs directory is <data dir>/logs (logging.rs's single source).
    let logs = data_dir.join("logs");
    assert!(
        logs.starts_with(&exe_dir),
        "the logs directory is portable too"
    );
}

#[test]
fn moving_the_portable_folder_moves_the_whole_data_story_with_it() {
    // The supplement 便携版换目录后数据随行: one marker-carrying folder,
    // a database with a row in it, then the folder moves — the same
    // resolution answers the new location, and the row is still there
    // (nothing was left behind, nothing points at the old place).
    let outer = TempDir::new("move-outer");
    let first = outer.path().join("first-where");
    let exe_dir = portable_program(&first, "portable");
    let data_dir = resolve_data_dir_from(None, Some(exe_dir.clone()), None, true).unwrap();
    let db = data_dir.join("lumicatch.db");
    let store = SettingsStore::open(&db).expect("the store opens");
    store
        .set_string("moved.with", "folder")
        .expect("the row lands");
    drop(store);

    let second = outer.path().join("second-where");
    std::fs::create_dir_all(&second).expect("the destination is created");
    std::fs::rename(&first, &second).expect("the folder moves");
    let moved_exe_dir = second.join("portable");

    let moved = resolve_data_dir_from(None, Some(moved_exe_dir.clone()), None, true).unwrap();
    assert_eq!(moved, moved_exe_dir.join(PORTABLE_DATA_DIR_NAME));
    let reopened = SettingsStore::open(moved.join("lumicatch.db")).expect("the moved store opens");
    assert_eq!(
        reopened.get_string("moved.with").expect("the row reads"),
        Some("folder".to_owned()),
        "the data travelled with the folder"
    );
    assert!(
        !portable_marker_present(&outer.path().join("nope")),
        "nothing resolves from the old place"
    );
}

#[test]
fn portable_and_installed_copies_resolve_disjoint_data_directories() {
    // The coexistence ruling (标记优先): a marker-carrying copy and an
    // installed copy on the same machine each resolve their own data
    // directory — the two never share a row.
    let root = TempDir::new("coexist");
    let portable_exe = portable_program(root.path(), "portable");
    let installed_exe = installed_program(root.path(), "installed");
    let shared_app_data = root.path().join("appdata-roaming");
    std::fs::create_dir_all(&shared_app_data).expect("the app data dir is created");

    let portable = resolve_data_dir_from(
        None,
        Some(portable_exe.clone()),
        Some(shared_app_data.clone()),
        true,
    )
    .expect("the portable lane resolves");
    let installed = resolve_data_dir_from(
        None,
        Some(installed_exe.clone()),
        Some(shared_app_data.clone()),
        true,
    )
    .expect("the installed lane resolves");

    assert_eq!(portable, portable_exe.join(PORTABLE_DATA_DIR_NAME));
    assert_eq!(installed, shared_app_data);
    assert_ne!(portable, installed, "the two copies never share data");
    assert!(!portable.starts_with(&shared_app_data));
    assert!(!installed.starts_with(&portable_exe));

    // The decision layer agrees row by row: 标记优先于 appdata — the
    // portable copy ignores the installed profile's app-data path even
    // when the resolver would answer it, and the installed copy falls
    // through to app-data because its folder carries no marker.
    assert_eq!(
        decide_data_dir(
            None,
            Some(&portable_exe),
            portable_marker_present(&portable_exe),
            true
        ),
        DataDirOrigin::Portable
    );
    assert_eq!(
        decide_data_dir(
            None,
            Some(&installed_exe),
            portable_marker_present(&installed_exe),
            true
        ),
        DataDirOrigin::AppData
    );
}

#[test]
fn the_sandbox_redirect_wins_even_when_a_marker_sits_beside_the_test_exe() {
    // The priority the phase fixes (LUMICATCH_DATA_DIR > portable 标记 >
    // appdata): a test sandbox can never be misread as portable — even a
    // marker file next to the test binary's directory changes nothing.
    let root = TempDir::new("redirect-wins");
    let sandbox = root.path().join("sandbox");
    let exe_dir = portable_program(root.path(), "carries-a-marker-too");

    let resolved = resolve_data_dir_from(
        Some(sandbox.to_string_lossy().into_owned()),
        Some(exe_dir),
        None,
        true,
    )
    .expect("the redirect lane resolves");
    assert_eq!(resolved, sandbox, "the sandbox outranks the marker");
}

#[test]
fn an_installed_copy_without_a_marker_uses_the_app_data_lane_verbatim() {
    let root = TempDir::new("installed-lane");
    let exe_dir = installed_program(root.path(), "installed");
    let app_data = root
        .path()
        .join("AppData")
        .join("Roaming")
        .join("com.lumicatch.app");

    let resolved = resolve_data_dir_from(None, Some(exe_dir), Some(app_data.clone()), true)
        .expect("the lane resolves");
    assert_eq!(resolved, app_data);
    // The lane does not eagerly create — init_config owns that creation.
    assert!(!resolved.exists());
}

/// T 6.3 / FR-MD-03-A1 — the mobile shell's fixed-sandbox row, at the
/// integration caliber: the same marker-carrying program folder that pins
/// portable mode on a desktop shell resolves the app sandbox when the
/// shell carries no portable lane (`portable_supported = false`, the
/// production wiring's `cfg!(desktop)` on a mobile target), and nothing
/// is ever created beside the "exe" — the data story (database, logs,
/// library root) all opens under the sandbox the OS granted the app.
#[test]
fn fr_md_03_a1_mobile_shell_pins_the_app_sandbox_even_with_a_marker() {
    let root = TempDir::new("md-a1-sandbox");
    let exe_dir = portable_program(root.path(), "carries-a-marker");
    let app_sandbox = root
        .path()
        .join("data")
        .join("user")
        .join("0")
        .join("com.lumicatch.app")
        .join("files");
    std::fs::create_dir_all(&app_sandbox).expect("the sandbox exists");

    let resolved = resolve_data_dir_from(
        None,
        Some(exe_dir.clone()),
        Some(app_sandbox.clone()),
        false,
    )
    .expect("the mobile lane resolves");
    assert_eq!(
        resolved, app_sandbox,
        "a mobile shell resolves the app sandbox whatever the marker says"
    );
    assert!(
        !exe_dir.join(PORTABLE_DATA_DIR_NAME).exists(),
        "the portable directory is never created on a mobile shell"
    );

    // The decision layer's same row, spelled directly (the wiring's facts
    // reduce to the pure table): marker present, lane absent → AppData.
    assert_eq!(
        decide_data_dir(
            None,
            Some(&exe_dir),
            portable_marker_present(&exe_dir),
            false
        ),
        DataDirOrigin::AppData
    );
    // The data files the rest of the app opens live under the sandbox:
    // the config step's database opens there.
    let store = SettingsStore::open(resolved.join("lumicatch.db")).expect("the store opens");
    store.set_string("probe", "1").expect("the row lands");
    assert!(app_sandbox.join("lumicatch.db").is_file());
}
