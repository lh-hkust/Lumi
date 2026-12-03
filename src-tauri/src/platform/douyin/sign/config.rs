//! Loading of `sign_config.toml` — the externalized home of the douyin sign
//! salts and platform parameters.
//!
//! **Why external:** Douyin rotates the Argus `secsdk` salt (and the ABogus
//! salt on algorithm updates). A rotated salt must be a config edit, not a
//! recompile + re-release: 换盐改配置即可生效.
//!
//! **Where the file lives.** The shipped file sits at the repository root
//! next to this crate (the source of truth during development). At runtime
//! [`SignConfig::load_default`] probes, in order:
//!
//! 1. `$LUMICATCH_SIGN_CONFIG` — explicit override (tests, support tooling);
//!    when set, only that path is probed;
//! 2. `sign_config.toml` next to the running executable (installed layout —
//!    the file travels with the app bundle);
//! 3. `sign_config.toml` in the current working directory;
//! 4. `../sign_config.toml` relative to the working directory (dev layout:
//!    `tauri dev` starts the binary with `src-tauri` as cwd, so this finds
//!    the repository-root file).
//!
//! Nothing found is an explicit [`SignError::ConfigNotFound`] listing every
//! probed location — never a silent fallback to defaults.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use super::error::{SignError, SignResult};

/// File name of the sign config on disk.
pub const CONFIG_FILE_NAME: &str = "sign_config.toml";

/// Environment variable holding an explicit config path override.
pub const CONFIG_ENV_OVERRIDE: &str = "LUMICATCH_SIGN_CONFIG";

/// The douyin `[douyin]` table of `sign_config.toml`.
///
/// Salts are the values the platform rotates; `app_id` / `app_version` /
/// `device_model` are the App-API request parameters the douyin adapter
/// (T 1.4) reads when it builds App-interface requests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DouyinSignConfig {
    /// Argus `x-secsdk-web-signature` salt (websign; from the page's
    /// secsdk-strategy string table — rotated by the platform).
    pub secsdk_salt: String,
    /// ABogus digest salt (`cus` on the builds the reference ports; `dhzx`
    /// on newer ones — a platform-rotated value too).
    pub abogus_salt: String,
    /// App-API `aid` (device registration / detail requests, T 1.4).
    pub app_id: i64,
    /// App-API `version_name` (e.g. `39.5.0`).
    pub app_version: String,
    /// App-API `device_type` model (e.g. `Pixel 6`).
    pub device_model: String,
}

/// Parsed `sign_config.toml` (currently only the douyin platform signs).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignConfig {
    /// The `[douyin]` table.
    pub douyin: DouyinSignConfig,
}

impl SignConfig {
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

    /// Parses and validates the config at `path`.
    ///
    /// Kept separate from [`Self::load_default`] so the salt-swap behavior
    /// (edit file → reload → different signature, no rebuild) is testable
    /// against a temp file without touching global state.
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
        let douyin = table
            .get("douyin")
            .ok_or_else(|| SignError::ConfigMissing {
                path: path.to_path_buf(),
                key: "douyin",
                expected: "a table",
            })?;
        let leaf = |name: &'static str| name.rsplit('.').next().unwrap_or(name);
        let str_key = |name: &'static str, expected: &'static str| -> SignResult<String> {
            let key = leaf(name);
            let value = douyin.get(key).ok_or(SignError::ConfigMissing {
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
            let value = douyin.get(key).ok_or(SignError::ConfigMissing {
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
            douyin: DouyinSignConfig {
                secsdk_salt: str_key("douyin.secsdk_salt", "a string")?,
                abogus_salt: str_key("douyin.abogus_salt", "a string")?,
                app_id: int_key("douyin.app_id", "an integer")?,
                app_version: str_key("douyin.app_version", "a string")?,
                device_model: str_key("douyin.device_model", "a string")?,
            },
        })
    }
}

/// The candidate config locations in [`SignConfig::load_default`] order.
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

    /// A minimal valid config body, with the salt lines separated out so the
    /// tests can swap them.
    const CONFIG_BODY: &str = "\n[douyin]\nsecsdk_salt = \"{secsdk}\"\nabogus_salt = \"{abogus}\"\napp_id = 1128\napp_version = \"39.5.0\"\ndevice_model = \"Pixel 6\"\n";

    fn temp_config(name: &str) -> PathBuf {
        let dir =
            env::temp_dir().join(format!("lumicatch-sign-config-test-{}", std::process::id()));
        fs::create_dir_all(&dir).expect("temp dir");
        dir.join(name)
    }

    fn write_config(path: &Path, secsdk: &str, abogus: &str) {
        fs::write(
            path,
            CONFIG_BODY
                .replace("{secsdk}", secsdk)
                .replace("{abogus}", abogus),
        )
        .expect("write config");
    }

    #[test]
    fn loads_all_fields_from_a_valid_file() {
        let path = temp_config("valid.toml");
        write_config(&path, "SALT_A", "cus");
        let config = SignConfig::load_from(&path).expect("valid config parses");
        assert_eq!(
            config,
            SignConfig {
                douyin: DouyinSignConfig {
                    secsdk_salt: "SALT_A".to_owned(),
                    abogus_salt: "cus".to_owned(),
                    app_id: 1128,
                    app_version: "39.5.0".to_owned(),
                    device_model: "Pixel 6".to_owned(),
                }
            }
        );
    }

    #[test]
    fn missing_file_is_an_explicit_parse_error() {
        let path = temp_config("does-not-exist.toml");
        let err = SignConfig::load_from(&path).expect_err("missing file must error");
        assert!(
            matches!(err, SignError::ConfigParse { .. }),
            "expected ConfigParse, got {err:?}"
        );
    }

    #[test]
    fn missing_key_is_an_explicit_error_naming_the_key() {
        let path = temp_config("missing-key.toml");
        fs::write(
            &path,
            "[douyin]\nsecsdk_salt = \"a\"\napp_id = 1128\napp_version = \"39.5.0\"\ndevice_model = \"Pixel 6\"\n",
        )
        .expect("write config");
        let err = SignConfig::load_from(&path).expect_err("missing key must error");
        match err {
            SignError::ConfigMissing { key, .. } => assert_eq!(key, "douyin.abogus_salt"),
            other => panic!("expected ConfigMissing, got {other:?}"),
        }
    }

    #[test]
    fn wrong_type_is_an_explicit_error() {
        let path = temp_config("wrong-type.toml");
        write_config(&path, "SALT_A", "cus");
        let raw = fs::read_to_string(&path).expect("read");
        fs::write(
            &path,
            raw.replace("app_id = 1128", "app_id = \"not an int\""),
        )
        .expect("write");
        let err = SignConfig::load_from(&path).expect_err("wrong type must error");
        match err {
            SignError::ConfigMissing { key, expected, .. } => {
                assert_eq!(key, "douyin.app_id");
                assert_eq!(expected, "an integer");
            }
            other => panic!("expected ConfigMissing, got {other:?}"),
        }
    }

    #[test]
    fn malformed_toml_is_an_explicit_parse_error() {
        let path = temp_config("malformed.toml");
        fs::write(&path, "[douyin\nnot toml").expect("write config");
        let err = SignConfig::load_from(&path).expect_err("malformed toml must error");
        assert!(
            matches!(err, SignError::ConfigParse { .. }),
            "expected ConfigParse, got {err:?}"
        );
    }

    /// The env override wins and short-circuits the search; a set-but-missing
    /// override is an error naming the path rather than a silent fallback to
    /// other locations.
    #[test]
    fn env_override_points_at_exactly_one_location() {
        let dir = env::temp_dir().join(format!("lumicatch-sign-env-test-{}", std::process::id()));
        fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("override.toml");
        write_config(&path, "ENV_SALT", "cus");

        // SAFETY of env-var juggling: tests in this crate run multi-threaded,
        // but each test uses a unique variable state and restores it; the
        // config env var is only consumed by `load_default`, which no other
        // test calls concurrently (serial execution within one test process
        // is not guaranteed — so keep this test the only `load_default` user).
        env::set_var(CONFIG_ENV_OVERRIDE, &path);
        let loaded = SignConfig::load_default();
        env::remove_var(CONFIG_ENV_OVERRIDE);

        let config = loaded.expect("env override config loads");
        assert_eq!(config.douyin.secsdk_salt, "ENV_SALT");

        env::set_var(CONFIG_ENV_OVERRIDE, dir.join("absent.toml"));
        let missing = SignConfig::load_default();
        env::remove_var(CONFIG_ENV_OVERRIDE);
        match missing.expect_err("missing env override must error") {
            SignError::ConfigNotFound { searched } => {
                assert_eq!(
                    searched.len(),
                    1,
                    "only the override is probed: {searched:?}"
                );
            }
            other => panic!("expected ConfigNotFound, got {other:?}"),
        }
    }
}
