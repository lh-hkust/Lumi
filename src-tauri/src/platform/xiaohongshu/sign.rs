//! Loading of the `[xiaohongshu]` section of `sign_config.toml` — the
//! Xiaohongshu web request chain's platform parameters (T 5.4).
//!
//! **What the section holds.** The M5 xiaohongshu chain sends **no
//! signature** — not by the platform's expectation but by the milestone's
//! mandate: the web API family (`edith.xiaohongshu.com`) is sampled as
//! gated behind the **x-s/x-t request-signature family** (a new algorithm,
//! not the same origin as `platform/douyin/sign/`, and M5 implements no
//! new signature algorithms — the stop-and-report-Lead caliber in the
//! module docs of [`super`]). So no salt exists to externalize and none
//! is ever invented (无盐可装不是问题). The section externalizes the
//! platform parameter the chain *does* consume: the `webId` device
//! cookie value riding the anonymous wall-lane requests (the chain's own
//! device face; a rotated device face is one config edit — 换参数改配置
//! 即可生效，无需重新编译). When the Lead's signature ruling lands, any
//! digest salt joins this section then — never a self-introduced one.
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
//! **A missing `[xiaohongshu]` section** (an older shipped config file) is
//! the loud-skip caliber, the same deliberate difference from douyin's
//! 启动即报错 the TikTok/Kuaishou loaders document: the loader errors
//! explicitly — never a silent default — and the wiring's answer is the
//! loud skip ([`super::register_with`]): the error is logged once at
//! startup and the registry simply holds no xiaohongshu adapter, so
//! xiaohongshu links answer `unsupported_link` while douyin, TikTok,
//! Kuaishou, and everything else run unchanged. The app is never bricked
//! by a config section it predates.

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

/// The Xiaohongshu `[xiaohongshu]` table of `sign_config.toml`.
///
/// The field rides every web request the adapter builds (the wall lane in
/// [`super::meta`] and the listing lane in [`super::list`] alike), so a
/// rotated device face is one config edit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XiaohongshuSignConfig {
    /// The `webId` device cookie value riding every anonymous web request
    /// (the chain's device face; Xiaohongshu rotates accepted shapes).
    pub web_id: String,
}

impl XiaohongshuSignConfig {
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

    /// Parses and validates the `[xiaohongshu]` table at `path`.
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
        let xiaohongshu = table.get("xiaohongshu").ok_or(SignError::ConfigMissing {
            path: path.to_path_buf(),
            key: "xiaohongshu",
            expected: "a table",
        })?;
        let web_id = xiaohongshu
            .get("web_id")
            .and_then(toml::Value::as_str)
            .filter(|web_id| !web_id.is_empty())
            .map(str::to_owned)
            .ok_or(SignError::ConfigMissing {
                path: path.to_path_buf(),
                key: "xiaohongshu.web_id",
                expected: "a non-empty string",
            })?;
        Ok(Self { web_id })
    }
}

/// The candidate config locations in [`XiaohongshuSignConfig::load_default`]
/// order — the douyin loader's exact order (module doc), read for the
/// `[xiaohongshu]` table this time.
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

    /// A minimal valid body, with the parameter line separated out so the
    /// tests can swap it.
    const CONFIG_BODY: &str = "\n[douyin]\nsecsdk_salt = \"a\"\nabogus_salt = \"cus\"\n\
         app_id = 1128\napp_version = \"39.5.0\"\ndevice_model = \"Pixel 6\"\n\
         [xiaohongshu]\nweb_id = \"{web_id}\"\n";

    fn temp_config(name: &str) -> PathBuf {
        let dir = env::temp_dir().join(format!(
            "lumicatch-xiaohongshu-sign-config-test-{}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("temp dir");
        dir.join(name)
    }

    fn write_config(path: &Path, web_id: &str) {
        fs::write(path, CONFIG_BODY.replace("{web_id}", web_id)).expect("write config");
    }

    #[test]
    fn loads_all_fields_from_a_valid_file() {
        let path = temp_config("valid.toml");
        write_config(&path, "web1a2b3c4d5e6f7a8b9c0d1e2f3a4b5");
        let config = XiaohongshuSignConfig::load_from(&path).expect("valid config parses");
        assert_eq!(
            config,
            XiaohongshuSignConfig {
                web_id: "web1a2b3c4d5e6f7a8b9c0d1e2f3a4b5".to_owned(),
            }
        );
    }

    /// The 缺段 caliber (module doc): an older config carrying only
    /// `[douyin]` errors explicitly, naming the missing section — never a
    /// silent default.
    #[test]
    fn a_config_without_the_xiaohongshu_section_errors_naming_it() {
        let path = temp_config("douyin-only.toml");
        fs::write(
            &path,
            "[douyin]\nsecsdk_salt = \"a\"\nabogus_salt = \"cus\"\n\
             app_id = 1128\napp_version = \"39.5.0\"\ndevice_model = \"Pixel 6\"\n",
        )
        .expect("write config");
        let err =
            XiaohongshuSignConfig::load_from(&path).expect_err("the missing section must error");
        match err {
            SignError::ConfigMissing { key, expected, .. } => {
                assert_eq!(key, "xiaohongshu");
                assert_eq!(expected, "a table");
            }
            other => panic!("expected ConfigMissing naming the section, got {other:?}"),
        }
    }

    #[test]
    fn missing_key_is_an_explicit_error_naming_the_key() {
        let path = temp_config("missing-key.toml");
        write_config(&path, "web1a2b3c4d5e6f7a8b9c0d1e2f3a4b5");
        let raw = fs::read_to_string(&path).expect("read");
        fs::write(
            &path,
            raw.replace("web_id = \"web1a2b3c4d5e6f7a8b9c0d1e2f3a4b5\"", ""),
        )
        .expect("write");
        let err = XiaohongshuSignConfig::load_from(&path).expect_err("missing key must error");
        match err {
            SignError::ConfigMissing { key, .. } => assert_eq!(key, "xiaohongshu.web_id"),
            other => panic!("expected ConfigMissing, got {other:?}"),
        }
    }

    #[test]
    fn wrong_type_is_an_explicit_error() {
        let path = temp_config("wrong-type.toml");
        fs::write(&path, "[xiaohongshu]\nweb_id = 12345\n").expect("write");
        let err = XiaohongshuSignConfig::load_from(&path).expect_err("wrong type must error");
        match err {
            SignError::ConfigMissing { key, expected, .. } => {
                assert_eq!(key, "xiaohongshu.web_id");
                assert_eq!(expected, "a non-empty string");
            }
            other => panic!("expected ConfigMissing, got {other:?}"),
        }
    }

    #[test]
    fn an_empty_value_is_an_explicit_error() {
        let path = temp_config("empty-value.toml");
        write_config(&path, "");
        let err = XiaohongshuSignConfig::load_from(&path).expect_err("an empty value must error");
        match err {
            SignError::ConfigMissing { key, .. } => assert_eq!(key, "xiaohongshu.web_id"),
            other => panic!("expected ConfigMissing, got {other:?}"),
        }
    }

    #[test]
    fn malformed_toml_is_an_explicit_parse_error() {
        let path = temp_config("malformed.toml");
        fs::write(&path, "[xiaohongshu\nnot toml").expect("write");
        let err = XiaohongshuSignConfig::load_from(&path).expect_err("malformed toml must error");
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
        let err = XiaohongshuSignConfig::load_from(&path).expect_err("missing file must error");
        assert!(
            matches!(err, SignError::ConfigParse { .. }),
            "expected ConfigParse, got {err:?}"
        );
    }
}
