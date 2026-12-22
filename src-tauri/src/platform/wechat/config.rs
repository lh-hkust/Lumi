//! Loading of the `[wechat]` section of `sign_config.toml` — the WeChat
//! Channels (视频号) finder-preview request face's platform parameters
//! (T 5.6, the A arm).
//!
//! **What the section holds.** The finder-preview face **signs nothing**
//! (design §3.4: there is no `a_bogus`/`X-Bogus` counterpart — `_rid` is a
//! client-generated request id that takes part in no digest, and the gate
//! is `baseReq.generalToken`), so **no salt exists to externalize and none
//! is invented** (无盐可装不是问题). What the section does externalize are
//! the platform-rotatable request-face parameters the chain consumes: the
//! feed page context (`feed_page_url`, the `_pageUrl` query parameter and
//! the `Referer`'s base) and the four Referer scene parameters
//! (`entry_card_type` / `comment_scene` / `appid` / `entry_scene`). A
//! platform page revamp is one config edit — 换参数改配置即可生效，无需重新编译.
//!
//! **What the section deliberately does NOT hold.** No decryption
//! parameter of any kind: the A arm (the only arm this milestone lands) is
//! the direct-link arm, and the B arm's `decrypt_prefix_bytes` belongs to
//! its own contract-evolution task (the task card's red line 1). An
//! unimplemented key is never pre-provisioned.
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
//! **A missing `[wechat]` section** (an older shipped config file) is the
//! loud-skip caliber, the same deliberate difference from douyin's
//! 启动即报错 the TikTok/Kuaishou/Xiaohongshu loaders document: the loader
//! errors explicitly — never a silent default — and the wiring's answer is
//! the loud skip ([`super::register_with`]): the error is logged once at
//! startup and the registry simply holds no wechat adapter, so WeChat
//! Channels links answer `unsupported_link` while douyin, TikTok,
//! Kuaishou, Xiaohongshu, and everything else run unchanged. The app is
//! never bricked by a config section it predates.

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

/// The WeChat Channels `[wechat]` table of `sign_config.toml` — the
/// request-face parameters only (module doc: no salt, no decrypt key).
///
/// Every field rides the `get_feed_info` request the adapter builds
/// ([`super::meta`]): `feed_page_url` as the `_pageUrl` query parameter and
/// the `Referer`'s base, the four integers as the `Referer`'s scene
/// parameters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WechatConfig {
    /// The finder-preview feed page context — the `_pageUrl` query
    /// parameter and the `Referer` base (the platform rotates its page
    /// paths).
    pub feed_page_url: String,
    /// The Referer scene parameter `entry_card_type`.
    pub entry_card_type: i64,
    /// The Referer scene parameter `comment_scene`.
    pub comment_scene: i64,
    /// The Referer scene parameter `appid`.
    pub appid: i64,
    /// The Referer scene parameter `entry_scene`.
    pub entry_scene: i64,
}

impl WechatConfig {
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

    /// Parses and validates the `[wechat]` table at `path`.
    ///
    /// Kept separate from [`Self::load_default`] so the missing-section /
    /// missing-key / wrong-type caliber is testable against a temp file
    /// without touching the process-global environment (the douyin
    /// loader's env-override test already pins the shared search behavior;
    /// a second env-juggling suite would race it inside the one parallel
    /// test binary).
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
        let wechat = table.get("wechat").ok_or(SignError::ConfigMissing {
            path: path.to_path_buf(),
            key: "wechat",
            expected: "a table",
        })?;
        let leaf = |name: &'static str| name.rsplit('.').next().unwrap_or(name);
        let str_key = |name: &'static str, expected: &'static str| -> SignResult<String> {
            let key = leaf(name);
            let value = wechat.get(key).ok_or(SignError::ConfigMissing {
                path: path.to_path_buf(),
                key: name,
                expected,
            })?;
            value
                .as_str()
                .map(str::to_owned)
                .ok_or(SignError::ConfigMissing {
                    path: path.to_path_buf(),
                    key: name,
                    expected,
                })
        };
        let int_key = |name: &'static str, expected: &'static str| -> SignResult<i64> {
            let key = leaf(name);
            let value = wechat.get(key).ok_or(SignError::ConfigMissing {
                path: path.to_path_buf(),
                key: name,
                expected,
            })?;
            value.as_integer().ok_or(SignError::ConfigMissing {
                path: path.to_path_buf(),
                key: name,
                expected,
            })
        };
        Ok(Self {
            feed_page_url: str_key("wechat.feed_page_url", "a string")?,
            entry_card_type: int_key("wechat.entry_card_type", "an integer")?,
            comment_scene: int_key("wechat.comment_scene", "an integer")?,
            appid: int_key("wechat.appid", "an integer")?,
            entry_scene: int_key("wechat.entry_scene", "an integer")?,
        })
    }
}

/// The candidate config locations in [`WechatConfig::load_default`] order —
/// the douyin loader's exact order (module doc), read for the `[wechat]`
/// table this time.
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
    /// tests can swap them (the kuaishou loader suite's shape).
    const CONFIG_BODY: &str = "\n[douyin]\nsecsdk_salt = \"a\"\nabogus_salt = \"cus\"\n\
         app_id = 1128\napp_version = \"39.5.0\"\ndevice_model = \"Pixel 6\"\n\
         [wechat]\nfeed_page_url = \"{feed_page_url}\"\nentry_card_type = 48\n\
         comment_scene = 39\nappid = 0\nentry_scene = 0\n";

    fn temp_config(name: &str) -> PathBuf {
        let dir = env::temp_dir().join(format!(
            "lumicatch-wechat-config-test-{}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("temp dir");
        dir.join(name)
    }

    fn write_config(path: &Path, feed_page_url: &str) {
        fs::write(path, CONFIG_BODY.replace("{feed_page_url}", feed_page_url))
            .expect("write config");
    }

    #[test]
    fn loads_all_fields_from_a_valid_file() {
        let path = temp_config("valid.toml");
        write_config(
            &path,
            "https://channels.weixin.qq.com/finder-preview/pages/feed",
        );
        let config = WechatConfig::load_from(&path).expect("valid config parses");
        assert_eq!(
            config,
            WechatConfig {
                feed_page_url: "https://channels.weixin.qq.com/finder-preview/pages/feed"
                    .to_owned(),
                entry_card_type: 48,
                comment_scene: 39,
                appid: 0,
                entry_scene: 0,
            }
        );
    }

    /// The 缺段 caliber (module doc): an older config carrying only
    /// `[douyin]` errors explicitly, naming the missing section — never a
    /// silent default.
    #[test]
    fn a_config_without_the_wechat_section_errors_naming_it() {
        let path = temp_config("douyin-only.toml");
        fs::write(
            &path,
            "[douyin]\nsecsdk_salt = \"a\"\nabogus_salt = \"cus\"\n\
             app_id = 1128\napp_version = \"39.5.0\"\ndevice_model = \"Pixel 6\"\n",
        )
        .expect("write config");
        let err = WechatConfig::load_from(&path).expect_err("the missing section must error");
        match err {
            SignError::ConfigMissing { key, expected, .. } => {
                assert_eq!(key, "wechat");
                assert_eq!(expected, "a table");
            }
            other => panic!("expected ConfigMissing naming the section, got {other:?}"),
        }
    }

    #[test]
    fn missing_key_is_an_explicit_error_naming_the_key() {
        let path = temp_config("missing-key.toml");
        fs::write(
            &path,
            "[wechat]\nentry_card_type = 48\ncomment_scene = 39\nappid = 0\nentry_scene = 0\n",
        )
        .expect("write");
        let err = WechatConfig::load_from(&path).expect_err("missing key must error");
        match err {
            SignError::ConfigMissing { key, .. } => assert_eq!(key, "wechat.feed_page_url"),
            other => panic!("expected ConfigMissing, got {other:?}"),
        }
    }

    #[test]
    fn wrong_type_is_an_explicit_error() {
        let path = temp_config("wrong-type.toml");
        fs::write(
            &path,
            "[wechat]\nfeed_page_url = \"https://channels.weixin.qq.com/finder-preview/pages/feed\"\n\
             entry_card_type = \"forty-eight\"\ncomment_scene = 39\nappid = 0\nentry_scene = 0\n",
        )
        .expect("write");
        let err = WechatConfig::load_from(&path).expect_err("wrong type must error");
        match err {
            SignError::ConfigMissing { key, expected, .. } => {
                assert_eq!(key, "wechat.entry_card_type");
                assert_eq!(expected, "an integer");
            }
            other => panic!("expected ConfigMissing, got {other:?}"),
        }
    }

    #[test]
    fn malformed_toml_is_an_explicit_parse_error() {
        let path = temp_config("malformed.toml");
        fs::write(&path, "[wechat\nnot toml").expect("write");
        let err = WechatConfig::load_from(&path).expect_err("malformed toml must error");
        assert!(
            matches!(err, SignError::ConfigParse { .. }),
            "expected ConfigParse, got {err:?}"
        );
    }

    /// The missing-file answer mirrors the douyin loader's: an explicit
    /// error naming the probed path (the search-order and env-override
    /// behaviors are the douyin loader's own, already pinned by its suite).
    #[test]
    fn a_missing_file_is_an_explicit_parse_error() {
        let path = temp_config("does-not-exist.toml");
        let err = WechatConfig::load_from(&path).expect_err("missing file must error");
        assert!(
            matches!(err, SignError::ConfigParse { .. }),
            "expected ConfigParse, got {err:?}"
        );
    }
}
