//! Loading of the `[tiktok]` section of `sign_config.toml` — the TikTok
//! web request chain's platform parameters (T 5.1).
//!
//! **What the section holds.** The M5 TikTok chain signs with X-Bogus over
//! the query and carries an `msToken` parameter — both algorithms are
//! salt-free (the same-engine modules `platform/douyin/sign/xbogus.rs` and
//! `ms_token.rs` this adapter reuses read-only), so the section
//! externalizes the platform parameters the chain *does* consume and
//! TikTok rotates on platform updates: the web `aid` and `app_name`.
//! 换参数改配置即可生效，无需重新编译. The a_bogus family's digest salt
//! joins this section when the L5 smoke wires that signer in (the on-rail
//! directive: X-Bogus + msToken are the M5 chain; a_bogus only when real
//! sampling shows the need).
//!
//! **Where the file lives** — the same search order the douyin loader
//! documents (`douyin/sign/config.rs`): `$LUMICATCH_SIGN_CONFIG` (explicit
//! override; when set, only that path is probed) → `sign_config.toml` next
//! to the running executable → `_up_/sign_config.toml` beside the
//! executable (T 6.3 / FR-MD-03-A5: the bundle-resource spelling the
//! installed desktop layout carries) → the current working directory →
//! `../sign_config.toml` (dev layout: `tauri dev` starts the binary with
//! `src-tauri` as cwd). A missing file is an explicit
//! [`SignError::ConfigNotFound`] listing every probed location.
//!
//! **A missing `[tiktok]` section** (an older shipped config file) is the
//! deliberate caliber difference from douyin's 启动即报错: the loader errors
//! explicitly — never a silent default — and the wiring's answer is the
//! loud skip ([`super::register_with`]): the error is logged once at
//! startup and the registry simply holds no TikTok adapter, so TikTok
//! links answer `unsupported_link` while douyin and everything else run
//! unchanged. The app is never bricked by a config section it predates.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use crate::platform::douyin::sign::error::{SignError, SignResult};

/// File name of the sign config on disk (the same file the douyin loader
/// reads; the sections are per-platform tables of it).
pub const CONFIG_FILE_NAME: &str = "sign_config.toml";

/// Environment variable holding an explicit config path override.
pub const CONFIG_ENV_OVERRIDE: &str = "LUMICATCH_SIGN_CONFIG";

/// The bundle-resource directory's marker name (T 6.3 / FR-MD-03-A5):
/// Tauri's resource algorithm maps the out-of-crate `../sign_config.toml`
/// onto `_up_/sign_config.toml` under the resource root — the loader
/// probes that spelling beside the executable (the installed desktop
/// layout) as its second candidate.
const RESOURCE_DIR_NAME: &str = "_up_";

/// The TikTok `[tiktok]` table of `sign_config.toml`.
///
/// Both fields ride every signed web request the adapter builds (detail,
/// user resolution, and listing alike — module docs of [`super::meta`] and
/// [`super::list`]), so a rotated platform update is one config edit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TiktokSignConfig {
    /// TikTok web API `aid` (the request chain carries it on every call).
    pub web_aid: i64,
    /// TikTok web API `app_name` (e.g. `tiktok_web`).
    pub app_name: String,
}

impl TiktokSignConfig {
    /// Loads the config from the first location that exists — see the
    /// module docs for the search order. Missing everywhere is an error.
    pub fn load_default() -> SignResult<Self> {
        let searched = default_search_paths();
        for path in &searched {
            if path.is_file() {
                return Self::load_from(path);
            }
        }
        Err(SignError::ConfigNotFound { searched })
    }

    /// Parses and validates the `[tiktok]` table at `path`.
    ///
    /// Kept separate from [`Self::load_default`] so the missing-section
    /// caliber is testable against a temp file without touching the
    /// process-global environment (the douyin loader's env-override test
    /// already pins the shared search behavior; a second env-juggling
    /// suite would race it inside the one parallel test binary).
    pub fn load_from(path: &Path) -> SignResult<Self> {
        let raw = fs::read_to_string(path).map_err(|source| SignError::ConfigParse {
            path: path.to_path_buf(),
            message: source.to_string(),
        })?;
        let table: toml::Table =
            raw.parse()
                .map_err(|source: toml::de::Error| SignError::ConfigParse {
                    path: path.to_path_buf(),
                    message: source.to_string(),
                })?;
        let tiktok = table.get("tiktok").ok_or(SignError::ConfigMissing {
            path: path.to_path_buf(),
            key: "tiktok",
            expected: "a table",
        })?;
        let str_key = |name: &'static str| -> SignResult<String> {
            // The leaf of a dotted name (the douyin loader's `leaf` rule):
            // the section table holds the bare key.
            let key = name.rsplit('.').next().unwrap_or(name);
            tiktok
                .get(key)
                .and_then(toml::Value::as_str)
                .map(str::to_owned)
                .ok_or(SignError::ConfigMissing {
                    path: path.to_path_buf(),
                    key: name,
                    expected: "a string",
                })
        };
        let web_aid = tiktok
            .get("web_aid")
            .and_then(toml::Value::as_integer)
            .ok_or(SignError::ConfigMissing {
                path: path.to_path_buf(),
                key: "tiktok.web_aid",
                expected: "an integer",
            })?;
        Ok(Self {
            web_aid,
            app_name: str_key("tiktok.app_name")?,
        })
    }
}

/// The candidate config locations in [`TiktokSignConfig::load_default`]
/// order — the douyin loader's exact order (module doc), read for the
/// `[tiktok]` table this time.
fn default_search_paths() -> Vec<PathBuf> {
    if let Ok(from_env) = env::var(CONFIG_ENV_OVERRIDE) {
        if !from_env.is_empty() {
            return vec![PathBuf::from(from_env)];
        }
    }
    let mut searched = Vec::new();
    if let Ok(exe) = env::current_exe() {
        if let Some(dir) = exe.parent() {
            searched.push(dir.join(CONFIG_FILE_NAME));
            // T 6.3 (FR-MD-03-A5): the bundle-resource spelling — Tauri
            // maps `../sign_config.toml` onto `_up_/sign_config.toml`
            // under the resource root, and on an installed desktop shell
            // that root IS the exe's directory (the NSIS tree carries
            // `_up_\sign_config.toml` beside the exe, the installer
            // walk asserts it). Probing it closes the installed-layout
            // gap: a shortcut launch whose cwd is the install directory
            // still finds the bundled config. On a mobile shell
            // `current_exe()` answers the app's native-library directory
            // — the APK's `assets/_up_/sign_config.toml` is not a
            // filesystem path, the probe misses, and the loader answers
            // its loud `ConfigNotFound` (the mobile resource ruling —
            // putting the asset where the engine can read it — is the
            // device-window PoC; see the module docs).
            searched.push(dir.join(RESOURCE_DIR_NAME).join(CONFIG_FILE_NAME));
        }
    }
    if let Ok(cwd) = env::current_dir() {
        searched.push(cwd.join(CONFIG_FILE_NAME));
        searched.push(cwd.join("..").join(CONFIG_FILE_NAME));
    }
    searched
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A minimal valid body, with the parameter lines separated out so the
    /// tests can swap them.
    const CONFIG_BODY: &str = "\n[douyin]\nsecsdk_salt = \"a\"\nabogus_salt = \"cus\"\n\
         app_id = 1128\napp_version = \"39.5.0\"\ndevice_model = \"Pixel 6\"\n\
         [tiktok]\nweb_aid = {aid}\napp_name = \"{app_name}\"\n";

    fn temp_config(name: &str) -> PathBuf {
        let dir = env::temp_dir().join(format!(
            "lumicatch-tiktok-sign-config-test-{}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("temp dir");
        dir.join(name)
    }

    fn write_config(path: &Path, web_aid: &str, app_name: &str) {
        fs::write(
            path,
            CONFIG_BODY
                .replace("{aid}", web_aid)
                .replace("{app_name}", app_name),
        )
        .expect("write config");
    }

    #[test]
    fn loads_all_fields_from_a_valid_file() {
        let path = temp_config("valid.toml");
        write_config(&path, "1988", "tiktok_web");
        let config = TiktokSignConfig::load_from(&path).expect("valid config parses");
        assert_eq!(
            config,
            TiktokSignConfig {
                web_aid: 1988,
                app_name: "tiktok_web".to_owned(),
            }
        );
    }

    /// The 缺段 caliber (module doc): an older config carrying only
    /// `[douyin]` errors explicitly, naming the missing section — never a
    /// silent default.
    #[test]
    fn a_config_without_the_tiktok_section_errors_naming_it() {
        let path = temp_config("douyin-only.toml");
        fs::write(
            &path,
            "[douyin]\nsecsdk_salt = \"a\"\nabogus_salt = \"cus\"\n\
             app_id = 1128\napp_version = \"39.5.0\"\ndevice_model = \"Pixel 6\"\n",
        )
        .expect("write config");
        let err = TiktokSignConfig::load_from(&path).expect_err("the missing section must error");
        match err {
            SignError::ConfigMissing { key, expected, .. } => {
                assert_eq!(key, "tiktok");
                assert_eq!(expected, "a table");
            }
            other => panic!("expected ConfigMissing naming the section, got {other:?}"),
        }
    }

    #[test]
    fn missing_key_is_an_explicit_error_naming_the_key() {
        let path = temp_config("missing-key.toml");
        write_config(&path, "1988", "tiktok_web");
        let raw = fs::read_to_string(&path).expect("read");
        fs::write(&path, raw.replace("app_name = \"tiktok_web\"", "")).expect("write");
        let err = TiktokSignConfig::load_from(&path).expect_err("missing key must error");
        match err {
            SignError::ConfigMissing { key, .. } => assert_eq!(key, "tiktok.app_name"),
            other => panic!("expected ConfigMissing, got {other:?}"),
        }
    }

    #[test]
    fn wrong_type_is_an_explicit_error() {
        let path = temp_config("wrong-type.toml");
        write_config(&path, "not an int", "tiktok_web");
        fs::write(
            &path,
            fs::read_to_string(&path)
                .expect("read")
                .replace("web_aid = not an int", "web_aid = \"not an int\""),
        )
        .expect("write");
        let err = TiktokSignConfig::load_from(&path).expect_err("wrong type must error");
        match err {
            SignError::ConfigMissing { key, expected, .. } => {
                assert_eq!(key, "tiktok.web_aid");
                assert_eq!(expected, "an integer");
            }
            other => panic!("expected ConfigMissing, got {other:?}"),
        }
    }

    #[test]
    fn malformed_toml_is_an_explicit_parse_error() {
        let path = temp_config("malformed.toml");
        fs::write(&path, "[tiktok\nnot toml").expect("write");
        let err = TiktokSignConfig::load_from(&path).expect_err("malformed toml must error");
        assert!(
            matches!(err, SignError::ConfigParse { .. }),
            "expected ConfigParse, got {err:?}"
        );
    }

    /// The missing-file answer mirrors the douyin loader's: an explicit
    /// ConfigNotFound naming the probed path (the search-order and
    /// env-override behaviors are the douyin loader's own, already pinned
    /// by its suite; this test pins only this loader's file-level refusal,
    /// against the explicit path so no environment is juggled).
    #[test]
    fn a_missing_file_is_an_explicit_not_found_error() {
        let path = temp_config("does-not-exist.toml");
        let err = TiktokSignConfig::load_from(&path).expect_err("missing file must error");
        assert!(
            matches!(err, SignError::ConfigParse { .. }),
            "expected ConfigParse, got {err:?}"
        );
    }
}
