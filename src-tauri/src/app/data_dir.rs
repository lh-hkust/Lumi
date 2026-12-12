//! The application data directory resolution (T 4.4 / FR-SH-05, NFR-PORT-02).
//!
//! One decision, three sources, a fixed priority — the truth table the
//! whole portable story rests on:
//!
//! | priority | source | when |
//! |---|---|---|
//! | 1 | `LUMICATCH_DATA_DIR` redirect | the variable is set (any value, even empty — the existing dev/test sandbox lane; a test sandbox must never be misread as portable) |
//! | 2 | **portable marker** | a `portable.marker` file sits beside the running executable (the portable zip lays one down beside the exe) |
//! | 3 | Tauri's `app_data_dir()` | neither of the above — the installed layout |
//!
//! The marker-first rule is the portable/installed coexistence ruling
//! (phase 4's 技术要点, documented in `docs/explanation/release-process.md`):
//! an installed copy and an unzipped portable copy on the same machine
//! each resolve their own data directory, so the two never share or
//! pollute one row of data — the installed copy has no marker beside its
//! exe and stays on `app_data_dir`; the portable copy's marker pins its
//! data to the program folder, so 数据（库/日志/配置）随程序走 (FR-SH-05)
//! and moving the folder moves the data with it.
//!
//! In portable mode the data directory is `<exe dir>/data` (the marker
//! file keeps the program root recognizable; `data/` keeps the database,
//! `logs/`, and the default library root `collections/` — the library
//! root default is data-dir-relative already, so it follows along).
//!
//! The decision itself is [`decide_data_dir`] — a pure function over
//! (redirect, exe dir, marker presence), table-tested below over both
//! Windows- and Unix-shaped exe paths (the decision is platform-independent;
//! the platform dimension of the truth table is the *shape* of the exe
//! path, pinned invariant). The wiring ([`resolve_data_dir_from`] /
//! [`resolve_data_dir`]) adds the filesystem facts and the eager
//! directory creation the redirect lane has always performed.

use std::path::{Path, PathBuf};

use tauri::Runtime;

use tauri::Manager;

/// The environment variable that redirects the whole data directory
/// (the dev-fixture sandbox lane — the primary dev/prod data-isolation
/// gate since audit r1; see `app/mod.rs`'s historical docs).
pub const REDIRECT_ENV: &str = "LUMICATCH_DATA_DIR";

/// The portable marker's file name.
///
/// FR-SH-05 names a "portable 标记" without fixing its form; the choice
/// (recorded here and in release-process.md): a plain text file named
/// `portable.marker` beside the executable. **Presence-only semantics**
/// — the content is never read, so a user can create the file empty to
/// make any copy portable. The portable zip ships one carrying a short
/// explanation (see `scripts/build.sh`).
pub const PORTABLE_MARKER_FILE_NAME: &str = "portable.marker";

/// The data directory's name inside the program folder in portable mode.
///
/// A subdirectory rather than the exe dir itself: the marker and the
/// program files stay recognizable at the root while the database, the
/// logs, and the default library root live under `data/` — the whole
/// folder still travels as one unit.
pub const PORTABLE_DATA_DIR_NAME: &str = "data";

/// Which source a launch's data directory comes from (the truth table's
/// rows, in priority order).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DataDirOrigin {
    /// The `LUMICATCH_DATA_DIR` redirect — the sandbox/test lane.
    Redirect,
    /// The portable marker beside the executable.
    Portable,
    /// Tauri's per-identifier app data directory — the installed layout.
    AppData,
}

/// Decides the data directory's origin — the pure truth-table core.
///
/// `redirect` is the raw environment value (`Some` for *set*, matching
/// the historical behavior — even an empty value wins, so a sandbox can
/// never fall through into portable mode); `exe_dir` is the running
/// executable's directory when `current_exe()` answered; `marker_present`
/// is whether the marker file sits in that directory.
pub fn decide_data_dir(
    redirect: Option<&str>,
    exe_dir: Option<&Path>,
    marker_present: bool,
) -> DataDirOrigin {
    // Priority 1: the redirect. A test sandbox (LUMICATCH_DATA_DIR) must
    // never be misread as portable — the redirect outranks the marker even
    // when a marker file happens to sit beside the test binary.
    if redirect.is_some() {
        return DataDirOrigin::Redirect;
    }
    // Priority 2: the portable marker — 标记优先于 appdata.
    if let Some(_dir) = exe_dir {
        if marker_present {
            return DataDirOrigin::Portable;
        }
    }
    // Priority 3: the installed layout.
    DataDirOrigin::AppData
}

/// Whether the portable marker sits in `dir` — a plain file check (a
/// directory named `portable.marker` does not count; only a file marks
/// a portable copy).
pub fn portable_marker_present(dir: &Path) -> bool {
    dir.join(PORTABLE_MARKER_FILE_NAME).is_file()
}

/// Resolves the data directory from the three filesystem facts.
///
/// The testable wiring core: the caller supplies the redirect value, the
/// exe directory, and the app-data path (the Tauri resolver's answer,
/// `None` when it fails), and this function applies the truth table and
/// performs the eager directory creation the redirect lane has always
/// done — the redirect and portable directories are created here with
/// readable errors (the app-data lane is left to `init_config`, which has
/// always created it after this resolution).
pub fn resolve_data_dir_from(
    redirect: Option<String>,
    exe_dir: Option<PathBuf>,
    app_data: Option<PathBuf>,
) -> Result<PathBuf, String> {
    match decide_data_dir(
        redirect.as_deref(),
        exe_dir.as_deref(),
        exe_dir.as_deref().is_some_and(portable_marker_present),
    ) {
        DataDirOrigin::Redirect => {
            let path = PathBuf::from(redirect.expect("the redirect arm carries the value"));
            create_data_dir(&path, "LUMICATCH_DATA_DIR")?;
            tracing::info!(
                data_dir = %path.display(),
                "data directory redirected (LUMICATCH_DATA_DIR override)"
            );
            Ok(path)
        }
        DataDirOrigin::Portable => {
            let exe_dir = exe_dir.expect("the portable arm carries the exe directory");
            let path = exe_dir.join(PORTABLE_DATA_DIR_NAME);
            create_data_dir(&path, "the portable data directory")?;
            tracing::info!(
                data_dir = %path.display(),
                marker = %exe_dir.join(PORTABLE_MARKER_FILE_NAME).display(),
                "data directory pinned beside the executable (portable marker)"
            );
            Ok(path)
        }
        DataDirOrigin::AppData => app_data.ok_or_else(|| {
            "failed to resolve the application data directory: the platform \
             resolver answered no path"
                .to_string()
        }),
    }
}

/// Creates `path` (the redirect and portable lanes' eager creation),
/// with the lane-named readable error.
fn create_data_dir(path: &Path, lane: &str) -> Result<(), String> {
    std::fs::create_dir_all(path)
        .map_err(|error| format!("failed to create {lane} {}: {error}", path.display()))
}

/// Resolves the application data directory, honoring the
/// `LUMICATCH_DATA_DIR` override, then the portable marker, then Tauri's
/// `app_data_dir()` — the truth table of this module's docs, wired to the
/// process's own facts.
///
/// Historical contract (unchanged for the redirect and app-data lanes —
/// the same function `app/mod.rs` owned since audit r1): the redirect
/// lane creates its directory eagerly with a readable error; the
/// app-data lane returns the resolver's path and `init_config` creates
/// it. T 4.4 inserts the portable lane between them.
pub fn resolve_data_dir<R: Runtime>(app: &tauri::AppHandle<R>) -> Result<PathBuf, String> {
    let redirect = std::env::var(REDIRECT_ENV).ok();
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|parent| parent.to_path_buf()));
    let app_data = app.path().app_data_dir().ok();
    resolve_data_dir_from(redirect, exe_dir, app_data)
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::storage::test_support::{temp_dir, TempDir};

    // The truth table: redirect × marker × exe-dir availability × the
    // platform-shaped exe paths. The decision is platform-independent —
    // the Windows-shaped (`C:\...`) and Unix-shaped (`/opt/...`) rows pin
    // that invariance (the tests run on either host; the paths are data).
    //
    // | redirect | exe_dir | marker | expected origin |
    // |----------|---------|--------|-----------------|
    // | set      | any     | any    | Redirect        |
    // | unset    | some    | yes    | Portable        |
    // | unset    | some    | no     | AppData         |
    // | unset    | none    | —      | AppData         |

    #[test]
    fn truth_table_redirect_outranks_everything_even_with_a_marker() {
        // A test sandbox must never be misread as portable: the redirect
        // wins even when a marker file sits beside the exe (row 1 over
        // rows where both are set — the priority the phase fixes).
        for exe_dir in [
            Some(Path::new("C:\\Lumi\\portable")),
            Some(Path::new("/opt/lumicatch")),
        ] {
            for marker in [true, false] {
                assert_eq!(
                    decide_data_dir(Some("D:\\sandbox"), exe_dir, marker),
                    DataDirOrigin::Redirect,
                    "redirect must outrank marker={marker} for exe_dir={exe_dir:?}"
                );
            }
        }
    }

    #[test]
    fn truth_table_marker_selects_portable_only_when_the_redirect_is_unset() {
        for exe_dir in [
            Some(Path::new("C:\\Lumi\\portable")),
            Some(Path::new("/opt/lumicatch")),
        ] {
            assert_eq!(
                decide_data_dir(None, exe_dir, true),
                DataDirOrigin::Portable,
                "a marker beside the exe pins portable mode (exe_dir={exe_dir:?})"
            );
            assert_eq!(
                decide_data_dir(None, exe_dir, false),
                DataDirOrigin::AppData,
                "without a marker the installed layout applies (exe_dir={exe_dir:?})"
            );
        }
    }

    #[test]
    fn truth_table_without_an_exe_directory_the_marker_cannot_apply() {
        // current_exe() failing (or answering no parent) can never turn
        // portable: there is no directory to pin the data to, and there
        // is no marker location — the installed layout is the only row.
        assert_eq!(decide_data_dir(None, None, true), DataDirOrigin::AppData);
        assert_eq!(decide_data_dir(None, None, false), DataDirOrigin::AppData);
        // An empty-string redirect is still *set* — the historical
        // behavior (env::var().ok() keeps it), so it still wins.
        assert_eq!(
            decide_data_dir(Some(""), None, true),
            DataDirOrigin::Redirect
        );
    }

    #[test]
    fn marker_detection_requires_a_plain_file() {
        let tmp: TempDir = temp_dir("data_dir_marker_file");
        std::fs::create_dir_all(&tmp.path).expect("the fixture directory is created");
        assert!(!portable_marker_present(&tmp.path), "no marker yet");
        // An empty marker file still marks a portable copy — the
        // semantics are presence-only, the content is never read.
        std::fs::write(tmp.path.join(PORTABLE_MARKER_FILE_NAME), "")
            .expect("the empty marker is laid down");
        assert!(portable_marker_present(&tmp.path));
        // A *directory* named portable.marker never counts — a stray
        // directory must not silently flip an installed copy to portable.
        let named_dir = tmp.path.join("named");
        std::fs::create_dir_all(named_dir.join(PORTABLE_MARKER_FILE_NAME))
            .expect("the marker-shaped directory is created");
        assert!(
            !portable_marker_present(&named_dir),
            "a directory named portable.marker is not a marker"
        );
    }

    #[test]
    fn wiring_portable_lane_pins_data_beside_the_exe_and_creates_it() {
        // resolve_data_dir_from with the portable facts: the data dir is
        // <exe dir>/data, created eagerly, and the app-data fact is
        // ignored even when present (coexistence: an installed profile's
        // app-data path is never read for a marker-carrying copy).
        let tmp: TempDir = temp_dir("data_dir_portable_lane");
        let exe_dir = tmp.path.join("program");
        std::fs::create_dir_all(&exe_dir).expect("the program directory is created");
        std::fs::write(exe_dir.join(PORTABLE_MARKER_FILE_NAME), "")
            .expect("the marker is laid down");
        let resolved = resolve_data_dir_from(
            None,
            Some(exe_dir.clone()),
            Some(PathBuf::from(
                "C:\\Users\\user\\AppData\\Roaming\\com.lumicatch.app",
            )),
        )
        .expect("the portable lane resolves");
        assert_eq!(resolved, exe_dir.join("data"));
        assert!(
            exe_dir.join("data").is_dir(),
            "the data directory is created"
        );
    }

    #[test]
    fn wiring_redirect_lane_keeps_its_historical_shape() {
        let tmp: TempDir = temp_dir("data_dir_redirect_lane");
        let sandbox = tmp.path.join("sandbox");
        let resolved = resolve_data_dir_from(
            Some(sandbox.to_string_lossy().into_owned()),
            None,
            Some(PathBuf::from(
                "C:\\Users\\user\\AppData\\Roaming\\com.lumicatch.app",
            )),
        )
        .expect("the redirect lane resolves");
        assert_eq!(resolved, sandbox);
        assert!(sandbox.is_dir(), "the redirect directory is created");
    }

    #[test]
    fn wiring_app_data_lane_passes_the_resolver_path_through() {
        let app_data = PathBuf::from("C:\\Users\\user\\AppData\\Roaming\\com.lumicatch.app");
        let resolved = resolve_data_dir_from(
            None,
            Some(PathBuf::from("C:\\Program Files\\Lumi")),
            Some(app_data.clone()),
        )
        .expect("the app-data lane resolves");
        assert_eq!(resolved, app_data);
    }

    #[test]
    fn wiring_app_data_lane_fails_readable_when_the_resolver_failed() {
        // No redirect, no marker, and Tauri's app-data resolver answered
        // nothing — the historical failure surface, message readable.
        let error =
            resolve_data_dir_from(None, Some(PathBuf::from("C:\\Program Files\\Lumi")), None)
                .expect_err("the unresolved lane fails");
        assert!(
            error.contains("failed to resolve the application data directory"),
            "the error names the failure: {error}"
        );
    }

    #[test]
    fn wiring_portable_lane_fails_readable_when_the_program_folder_is_unwritable() {
        // A read-only program folder: the eager creation surfaces the
        // readable error instead of silently archiving elsewhere.
        let tmp: TempDir = temp_dir("data_dir_portable_ro");
        let exe_dir = tmp.path.join("program");
        std::fs::create_dir_all(&exe_dir).expect("the program directory is created");
        std::fs::write(exe_dir.join(PORTABLE_MARKER_FILE_NAME), "")
            .expect("the marker is laid down");
        // Make the program folder read-only on Windows: remove the
        // directory-write ACL by marking read-only via the readonly bit
        // only blocks file creation in the root for some tools; the
        // portable reliable cross-platform way to force the failure is a
        // *file* occupying the data directory's name.
        std::fs::write(exe_dir.join(PORTABLE_DATA_DIR_NAME), "occupied")
            .expect("the data path is occupied by a file");
        let error = resolve_data_dir_from(None, Some(exe_dir), None)
            .expect_err("the occupied data path fails");
        assert!(
            error.contains("portable data directory"),
            "the error names the portable lane: {error}"
        );
    }
}
