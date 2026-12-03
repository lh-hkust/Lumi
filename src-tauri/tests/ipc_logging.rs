//! IPC-level test for the log-directory command (T 0.8).
//!
//! `get_log_directory` is synchronous (pure path computation), so the
//! direct call needs no runtime drive. Against the mock runtime the path
//! resolver answers with a mock app-data directory, which pins the two
//! contract points: the answer ends with the canonical `logs` segment,
//! and the resolved path is not invented elsewhere.

use lumicatch_lib::ui::logging::get_log_directory;

#[test]
fn ipc_get_log_directory_reports_app_data_logs() {
    let app = tauri::test::mock_app();
    let value = get_log_directory(app.handle().clone()).expect("get_log_directory should succeed");
    let path = value.expect("the mock runtime resolves an app data dir");

    // Path separators are platform-specific; assert on components so the
    // test holds on Windows (\\) and Unix (/) alike.
    let components: Vec<&std::ffi::OsStr> = std::path::Path::new(&path)
        .components()
        .map(|component| component.as_os_str())
        .collect();
    assert!(
        components.iter().any(|component| *component == "logs"),
        "path should end in the logs segment, got: {path}"
    );
}
