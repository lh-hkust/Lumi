//! The update channel table (T 4.5 / FR-SH-06) — pure.
//!
//! One build belongs to one update channel, decided by the same
//! build-time variable that decides the activation scope
//! (`LUMICATCH_RELEASE_CHANNEL`, spec refinement A1): a binary has one
//! channel and one scope, never a runtime setting. The table:
//!
//! | build scope   | update channel | meaning                                     |
//! |---------------|----------------|---------------------------------------------|
//! | `preview`     | *none*         | not distributed over an update channel      |
//! | `beta`        | beta           | the 内测 channel                             |
//! | `stable`      | stable         | the 稳定 channel                            |
//!
//! A `preview` build therefore never contacts an update server: it has
//! no channel, and the update commands answer `update_no_channel`
//! without a request. The beta and stable channels are two *distinct*
//! endpoints with two *distinct* signing keys, so the 内测 release rides
//! ahead of the stable one (the beta channel serves a version before
//! the stable channel does), and a leaked beta key never touches the
//! stable channel (the risk table's "泄露则换通道公钥发版").
//!
//! The concrete endpoint URLs are release configuration (T 4.10's
//! gate): the defaults below are **placeholders** on a reserved domain,
//! overridable at build time through `LUMICATCH_UPDATE_BETA_ENDPOINT` /
//! `LUMICATCH_UPDATE_STABLE_ENDPOINT` (declared for rebuild in
//! `build.rs`). The stable channel's URL must be `https` like every
//! real endpoint — the updater plugin itself refuses non-`https`
//! endpoints in release builds, and the table's own test pins the
//! scheme.

use crate::app::activation::ActivationScope;

/// The update channels a release build can belong to (FR-SH-06's two).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateChannel {
    /// The 内测 channel — receives each version first.
    Beta,
    /// The 稳定 channel — receives each version after the soak.
    Stable,
}

impl UpdateChannel {
    /// The channel's own name (log lines and tests).
    pub fn name(self) -> &'static str {
        match self {
            Self::Beta => "beta",
            Self::Stable => "stable",
        }
    }
}

/// The build-time variable carrying this channel's endpoint URL.
pub const BETA_ENDPOINT_ENV: &str = "LUMICATCH_UPDATE_BETA_ENDPOINT";
pub const STABLE_ENDPOINT_ENV: &str = "LUMICATCH_UPDATE_STABLE_ENDPOINT";

/// The placeholder endpoints (T 4.10 injects the real ones through the
/// build-time variables above). The `.example` domain is RFC 2606
/// reserved — it can never resolve, so a build that ships with
/// placeholders has a dead update lane (the check fails, the app is
/// unaffected — FR-SH-06-H2), never an accidental live one.
const DEFAULT_BETA_ENDPOINT: &str = "https://updates.lumicatch.example/beta/latest.json";
const DEFAULT_STABLE_ENDPOINT: &str = "https://updates.lumicatch.example/stable/latest.json";

/// The channel a build of this scope updates over: `preview` has none.
pub fn channel_for(scope: ActivationScope) -> Option<UpdateChannel> {
    match scope {
        ActivationScope::Preview => None,
        ActivationScope::Beta => Some(UpdateChannel::Beta),
        ActivationScope::Stable => Some(UpdateChannel::Stable),
    }
}

/// The channel's endpoint URL — the build-time injected value when one
/// was provided, the placeholder otherwise. Pure over its arguments so
/// the table is testable without a process environment.
pub fn endpoint_for(
    channel: UpdateChannel,
    beta_env: Option<&str>,
    stable_env: Option<&str>,
) -> String {
    let injected = match channel {
        UpdateChannel::Beta => beta_env,
        UpdateChannel::Stable => stable_env,
    };
    match injected.map(str::trim) {
        Some("") | None => match channel {
            UpdateChannel::Beta => DEFAULT_BETA_ENDPOINT,
            UpdateChannel::Stable => DEFAULT_STABLE_ENDPOINT,
        }
        .to_owned(),
        Some(url) => url.to_owned(),
    }
}

/// Whether an endpoint URL points at this machine (the dev lane's mock
/// server). Loopback endpoints must bypass any machine proxy — the
/// same rule the streaming-downloader suite's loopback client already
/// applies (`tests/common`: a proxy must never sit between the app
/// and its own loopback).
pub fn is_loopback(endpoint: &url::Url) -> bool {
    match endpoint.host() {
        Some(url::Host::Domain(host)) => host.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(address)) => address.is_loopback(),
        Some(url::Host::Ipv6(address)) => address.is_loopback(),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The table every consumer of the channel decision pins against:
    /// preview has no channel; beta and stable are themselves.
    #[test]
    fn the_scope_to_channel_table() {
        assert_eq!(channel_for(ActivationScope::Preview), None);
        assert_eq!(
            channel_for(ActivationScope::Beta),
            Some(UpdateChannel::Beta)
        );
        assert_eq!(
            channel_for(ActivationScope::Stable),
            Some(UpdateChannel::Stable)
        );
        assert_eq!(UpdateChannel::Beta.name(), "beta");
        assert_eq!(UpdateChannel::Stable.name(), "stable");
    }

    /// The two channels are two distinct endpoints, both `https`, both
    /// parseable — "内测先于稳定收到同一版本" rides on the beta endpoint
    /// being a different URL from the stable one.
    #[test]
    fn the_channels_are_distinct_https_endpoints() {
        let beta = endpoint_for(UpdateChannel::Beta, None, None);
        let stable = endpoint_for(UpdateChannel::Stable, None, None);
        assert_ne!(beta, stable);
        for url in [&beta, &stable] {
            let parsed = url::Url::parse(url).expect("the placeholder endpoint parses");
            assert_eq!(parsed.scheme(), "https", "{url}");
            assert!(parsed.path().contains("latest.json"), "{url}");
        }
        assert!(beta.contains("beta"), "{beta}");
        assert!(stable.contains("stable"), "{stable}");
    }

    /// The endpoints are injectable at build time; an empty value counts
    /// as unset (the placeholder stands in).
    #[test]
    fn endpoints_are_build_time_injectable() {
        assert_eq!(
            endpoint_for(
                UpdateChannel::Beta,
                Some("https://real.example/b.json"),
                None
            ),
            "https://real.example/b.json"
        );
        assert_eq!(
            endpoint_for(
                UpdateChannel::Stable,
                None,
                Some(" https://real.example/s.json ")
            ),
            "https://real.example/s.json"
        );
        assert_eq!(
            endpoint_for(UpdateChannel::Beta, Some("  "), None),
            endpoint_for(UpdateChannel::Beta, None, None)
        );
        // Each channel reads only its own variable.
        assert_eq!(
            endpoint_for(
                UpdateChannel::Beta,
                None,
                Some("https://real.example/s.json")
            ),
            endpoint_for(UpdateChannel::Beta, None, None)
        );
    }

    /// The loopback rule the dev lane relies on: `localhost` and the
    /// 127.* / ::1 addresses bypass the machine proxy; everything else
    /// (including the placeholder production endpoints) does not.
    #[test]
    fn loopback_endpoints_are_recognized() {
        for url in [
            "http://localhost:5182/beta/latest.json",
            "http://127.0.0.1:5182/beta/latest.json",
            "http://[::1]:5182/beta/latest.json",
        ] {
            let parsed = url::Url::parse(url).expect("the URL parses");
            assert!(is_loopback(&parsed), "{url}");
        }
        for url in [
            "https://updates.lumicatch.example/beta/latest.json",
            "https://updates.example.com/beta/latest.json",
        ] {
            let parsed = url::Url::parse(url).expect("the URL parses");
            assert!(!is_loopback(&parsed), "{url}");
        }
    }
}
