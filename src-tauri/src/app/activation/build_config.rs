// The activation build configuration (T 4.6 / FR-SH-09 ACT-05).
//
// One decision, used in two places: the build script (`build.rs`)
// includes this file verbatim and turns a refusal into a compile
// failure; the crate compiles it as [`super::build_config`] and unit-
// tests the same function. Because the build script includes it, the
// file uses nothing but `std` and names no other module's items.
//
// * A **debug build** (cargo's debug profile — `cargo test`, `tauri dev`)
//   is always a pre-release build: scope `preview`, the development key
//   only. The two environment variables are ignored, so test results
//   never depend on the machine that runs them.
// * A **release build** reads `LUMICATCH_RELEASE_CHANNEL`
//   (`preview` / `beta` / `stable`, defaulting to `preview`) and
//   `LUMICATCH_ACTIVATION_PUBLIC_KEY` (the production key, 64 hex
//   characters). A stable build refuses to compile without a
//   well-formed production key; a malformed key is refused on every
//   scope. Refusals name the variable that is missing or wrong.

/// The build-time variable naming a release build's scope (and its
/// update channel — the two share this one variable).
pub const RELEASE_CHANNEL_ENV: &str = "LUMICATCH_RELEASE_CHANNEL";

/// The build-time variable carrying the production verification key.
pub const RELEASE_PUBLIC_KEY_ENV: &str = "LUMICATCH_ACTIVATION_PUBLIC_KEY";

/// The three scope names, in rank order.
pub const SCOPE_NAMES: [&str; 3] = ["preview", "beta", "stable"];

/// What one build embeds for activation: its scope, and the production
/// verification key when the build carries one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BuildConfig {
    /// `preview`, `beta` or `stable`.
    pub scope: &'static str,
    /// The production key's 32 bytes, when configured.
    pub release_public_key: Option<[u8; 32]>,
}

/// A debug build: the pre-release scope, the development key only.
pub fn debug_build() -> BuildConfig {
    BuildConfig {
        scope: SCOPE_NAMES[0],
        release_public_key: None,
    }
}

/// A release build's configuration from its two environment variables.
/// The error text names the variable to fix.
pub fn release_build(
    channel: Option<&str>,
    public_key: Option<&str>,
) -> Result<BuildConfig, String> {
    let scope = match channel.map(str::trim) {
        None | Some("") => SCOPE_NAMES[0],
        Some(value) => SCOPE_NAMES
            .iter()
            .copied()
            .find(|name| name.eq_ignore_ascii_case(value))
            .ok_or_else(|| {
                format!(
                    "`{RELEASE_CHANNEL_ENV}` must be one of preview, beta or stable (got `{value}`)"
                )
            })?,
    };
    let release_public_key = match public_key.map(str::trim) {
        None | Some("") => {
            if scope == "stable" {
                return Err(format!(
                    "`{RELEASE_PUBLIC_KEY_ENV}` is required for a stable build: \
                     it must hold the production verification key (64 hexadecimal characters)"
                ));
            }
            None
        }
        Some(value) => Some(parse_public_key(value).ok_or_else(|| {
            format!("`{RELEASE_PUBLIC_KEY_ENV}` must be exactly 64 hexadecimal characters")
        })?),
    };
    Ok(BuildConfig {
        scope,
        release_public_key,
    })
}

/// Parses 64 hexadecimal characters into a verification key.
pub fn parse_public_key(value: &str) -> Option<[u8; 32]> {
    let digits: String = value.chars().filter(|c| !c.is_whitespace()).collect();
    if digits.len() != 64 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut key = [0u8; 32];
    for (index, slot) in key.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&digits[index * 2..index * 2 + 2], 16).ok()?;
    }
    Some(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";

    #[test]
    fn a_debug_build_is_always_the_pre_release_scope() {
        // The environment is not even consulted: a developer who exported
        // `stable` for a package build gets the same test binary as
        // everyone else.
        let config = debug_build();
        assert_eq!(config.scope, "preview");
        assert_eq!(config.release_public_key, None);
    }

    #[test]
    fn release_scopes_default_to_preview_and_read_the_channel() {
        assert_eq!(release_build(None, None).unwrap().scope, "preview");
        assert_eq!(release_build(Some(""), None).unwrap().scope, "preview");
        assert_eq!(release_build(Some(" beta "), None).unwrap().scope, "beta");
        assert_eq!(
            release_build(Some("Stable"), Some(KEY)).unwrap().scope,
            "stable"
        );
        for bad in ["dev", "production", "1"] {
            let error = release_build(Some(bad), None).unwrap_err();
            assert!(error.contains(RELEASE_CHANNEL_ENV), "{error}");
            assert!(error.contains(bad), "{error}");
        }
    }

    #[test]
    fn a_stable_build_refuses_to_compile_without_the_production_key() {
        // FR-SH-09-A9: the refusal names the variable to set.
        for key in [None, Some(""), Some("   ")] {
            let error = release_build(Some("stable"), key).unwrap_err();
            assert!(error.contains(RELEASE_PUBLIC_KEY_ENV), "{error}");
            assert!(error.contains("stable"), "{error}");
        }
        assert!(release_build(Some("stable"), Some(KEY)).is_ok());
    }

    #[test]
    fn a_malformed_production_key_is_refused_on_every_scope() {
        for scope in ["preview", "beta", "stable"] {
            for bad in ["abc", "zz", &KEY[..63], &format!("{KEY}00")] {
                let error = release_build(Some(scope), Some(bad)).unwrap_err();
                assert!(error.contains(RELEASE_PUBLIC_KEY_ENV), "{error}");
            }
        }
    }

    #[test]
    fn a_well_formed_key_is_optional_below_stable_and_embedded_when_given() {
        assert_eq!(
            release_build(Some("preview"), None)
                .unwrap()
                .release_public_key,
            None
        );
        let embedded = release_build(Some("beta"), Some(KEY))
            .unwrap()
            .release_public_key;
        let mut expected = [0u8; 32];
        for (index, slot) in expected.iter_mut().enumerate() {
            *slot = index as u8;
        }
        assert_eq!(embedded, Some(expected));
        assert_eq!(parse_public_key(&KEY.to_ascii_uppercase()), Some(expected));
    }
}
