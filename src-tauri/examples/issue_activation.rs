//! Development issuer tool for activation codes (T 4.6 / FR-SH-09).
//!
//! Signs an activation code for one device fingerprint with the
//! **development issuer key** — the key pair whose public half is the
//! constant `lumicatch_lib::app::activation::ACTIVATION_DEV_PUBLIC_KEY`.
//! A code printed here verifies on pre-release builds (including every
//! debug build) and beta builds; a stable build refuses it by name
//! (`activation_dev_signed`, ACT-02). Every printed code is
//! self-checked against the built-in development public key first, so
//! `--key` only says where the development seed lives — a seed that is
//! not the development pair fails the self-check and nothing is
//! printed. Production codes are issued by the production key holder's
//! own channel, never through this tool.
//!
//! This is development tooling, not a product surface. The private seed
//! is **never** in the source: it comes from the first of
//!
//! 1. `--key <path>`,
//! 2. the environment variable `LUMICATCH_ACTIVATION_ISSUER_KEY`,
//! 3. `<repo>/src-tauri/.secrets/activation-dev.seed` (git-ignored),
//!
//! and the tool never prints or logs any part of it.
//!
//! ## First-time key generation
//!
//! ```text
//! cargo run --offline --example issue_activation -- --generate-dev-key
//! ```
//!
//! generates a fresh development seed at the key path (refusing to
//! overwrite an existing one) and prints the matching public key as a
//! Rust array literal for `ACTIVATION_DEV_PUBLIC_KEY`. The seed is then
//! shared with other issuers through a channel outside git.
//!
//! ## Issuing
//!
//! ```text
//! cargo run --offline --example issue_activation -- \
//!   --device <device code> [--scope preview|beta|stable] \
//!   [--days <n> | --expires <YYYY-MM-DD> | --forever]
//! ```
//!
//! The device code is the value the app's activation entry shows (four
//! groups of eight hex digits); separators and case are ignored. With no
//! validity named, a pre-release or beta code is valid for 30 days; a
//! stable code is refused until its validity is explicit (ACT-03).
//! `--expires` is valid through the named day (UTC); the UI shows the
//! instant in the local time zone.

use std::path::{Path, PathBuf};

use lumicatch_lib::app::activation::code::{inspect, Verdict, ACTIVATION_DEV_PUBLIC_KEY};
use lumicatch_lib::app::activation::fingerprint::parse_fingerprint_hex;
use lumicatch_lib::app::activation::issuing::{parse_seed, IssueError, Issuer, Validity};
use lumicatch_lib::app::activation::{ActivationScope, TrustAnchors};
use ring::rand::{SecureRandom, SystemRandom};

const ISSUER_KEY_ENV: &str = "LUMICATCH_ACTIVATION_ISSUER_KEY";
const DEFAULT_SEED_FILE: &str = ".secrets/activation-dev.seed";
const USAGE: &str = "usage: cargo run --offline --example issue_activation -- --generate-dev-key\n\
                           cargo run --offline --example issue_activation -- --device <device code> \\\n\
                           [--scope preview|beta|stable] [--days <n> | --expires <YYYY-MM-DD> | --forever] \\\n\
                           [--key <seed file>]";
const KEY_HELP: &str = "to create a development key pair, run: \
                        cargo run --offline --example issue_activation -- --generate-dev-key";

fn main() -> std::process::ExitCode {
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("issue_activation: {message}");
            eprintln!("{USAGE}");
            std::process::ExitCode::FAILURE
        }
    }
}

/// The issue request after parsing.
struct Request {
    device: Option<String>,
    scope: ActivationScope,
    validity: Validity,
    key_path: Option<PathBuf>,
    generate: bool,
}

fn run() -> Result<(), String> {
    let mut request = Request {
        device: None,
        scope: ActivationScope::Preview,
        validity: Validity::Default,
        key_path: None,
        generate: false,
    };
    let mut arguments = std::env::args().skip(1);
    let mut validity_named = false;
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--device" => {
                request.device = Some(
                    arguments
                        .next()
                        .ok_or("--device needs the device code the app shows")?,
                )
            }
            "--scope" => {
                let value = arguments
                    .next()
                    .ok_or("--scope needs preview, beta or stable")?;
                request.scope = match value.trim() {
                    "preview" => ActivationScope::Preview,
                    "beta" => ActivationScope::Beta,
                    "stable" => ActivationScope::Stable,
                    other => {
                        return Err(format!(
                            "`{other}` is not a scope (preview, beta or stable)"
                        ))
                    }
                };
            }
            "--days" => {
                let days: u32 = arguments
                    .next()
                    .ok_or("--days needs a whole number of days")?
                    .parse()
                    .map_err(|_| "--days needs a whole number of days".to_owned())?;
                if days == 0 {
                    return Err("--days must be at least 1".to_owned());
                }
                request.validity = Validity::Days(days);
                validity_named = true;
            }
            "--expires" => {
                let date = arguments
                    .next()
                    .ok_or("--expires needs a date (YYYY-MM-DD)")?;
                let day = chrono::NaiveDate::parse_from_str(&date, "%Y-%m-%d")
                    .map_err(|_| format!("--expires is not a YYYY-MM-DD date: {date}"))?;
                // Valid through the named day: the code lapses at the
                // next day's midnight, UTC.
                let lapse = (day + chrono::Duration::days(1))
                    .and_hms_opt(0, 0, 0)
                    .and_then(|instant| u32::try_from(instant.and_utc().timestamp()).ok())
                    .ok_or("--expires reaches past the year 2106")?;
                request.validity = Validity::Until(lapse);
                validity_named = true;
            }
            "--forever" => {
                request.validity = Validity::Forever;
                validity_named = true;
            }
            "--key" => {
                request.key_path = Some(PathBuf::from(
                    arguments
                        .next()
                        .ok_or("--key needs the path of a seed file")?,
                ))
            }
            "--generate-dev-key" => request.generate = true,
            other => return Err(format!("unknown argument `{other}`")),
        }
    }

    if request.generate {
        return generate_key(key_path(request.key_path));
    }
    if validity_named && request.validity == Validity::Default {
        return Err("name the validity once: --days, --expires or --forever".to_owned());
    }

    let device_text = request.device.as_deref().ok_or("--device is required")?;
    let device = parse_fingerprint_hex(device_text)
        .ok_or_else(|| format!("`{device_text}` is not a device code (32 hex digits)"))?;
    let seed = read_seed(key_path(request.key_path))?;
    let issuer = Issuer::from_seed(&seed).map_err(|_| "the issuer seed was rejected".to_owned())?;
    let now =
        u64::try_from(chrono::Utc::now().timestamp().max(0)).map_err(|_| "the clock".to_owned())?;
    let code = issuer
        .issue_with(&device, request.scope, request.validity, now)
        .map_err(|error: IssueError| error.to_string())?;

    // The self-check: the printed code must verify against the
    // development public key the app ships, for the device it was asked
    // for, right now — on a pre-release build's reading.
    let anchors = TrustAnchors::development_only();
    match inspect(&code, &device, now, &anchors, ActivationScope::Preview) {
        Verdict::Valid(payload) => {
            // The code alone goes to standard output, so it can be piped.
            println!("{code}");
            eprintln!(
                "issued for device {} (scope {}, expires_at = {:?})",
                lumicatch_lib::app::activation::fingerprint::fingerprint_hex(&device),
                request.scope.code(),
                payload.expires_at
            );
            if issuer.public_key() == ACTIVATION_DEV_PUBLIC_KEY {
                eprintln!(
                    "signed with the development key: valid on pre-release and beta builds, \
                     refused by stable builds"
                );
            } else {
                eprintln!("signed with a key that is not the built-in development key");
            }
            Ok(())
        }
        verdict => Err(format!(
            "the issued code did not verify against the built-in development public key ({verdict:?}); \
             the seed file and ACTIVATION_DEV_PUBLIC_KEY no longer match"
        )),
    }
}

/// Where the issuer seed comes from: `--key`, then the environment, then
/// the repository's ignored default path.
fn key_path(explicit: Option<PathBuf>) -> PathBuf {
    explicit
        .or_else(|| std::env::var(ISSUER_KEY_ENV).ok().map(PathBuf::from))
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join(DEFAULT_SEED_FILE))
}

/// Reads and validates the issuer seed; the error carries the generation
/// steps when no source holds one.
fn read_seed(path: PathBuf) -> Result<[u8; 32], String> {
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(format!(
            "no issuer seed at {} (set --key or {ISSUER_KEY_ENV} to use another path); {KEY_HELP}",
            path.display()
        ))
        }
        Err(error) => {
            return Err(format!(
                "the issuer seed at {} could not be read: {error}",
                path.display()
            ))
        }
    };
    parse_seed(&text)
        .map_err(|error| format!("the issuer seed at {} is unusable: {error}", path.display()))
}

/// Generates a fresh development seed at `path` and prints its public key
/// as a Rust array literal. Refuses to overwrite an existing seed.
fn generate_key(path: PathBuf) -> Result<(), String> {
    if path.exists() {
        return Err(format!(
            "refusing to overwrite the existing seed at {} (move it away first)",
            path.display()
        ));
    }
    let mut seed = [0u8; 32];
    SystemRandom::new()
        .fill(&mut seed)
        .map_err(|_| "the system random source failed".to_owned())?;
    let issuer =
        Issuer::from_seed(&seed).map_err(|_| "the generated seed was rejected".to_owned())?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("{} could not be created: {error}", parent.display()))?;
    }
    let hex: String = seed.iter().map(|byte| format!("{byte:02x}")).collect();
    std::fs::write(&path, format!("{hex}\n")).map_err(|error| {
        format!(
            "the seed could not be written to {}: {error}",
            path.display()
        )
    })?;
    eprintln!(
        "generated a development seed at {} (keep it out of git); its public key:",
        path.display()
    );
    println!("pub const ACTIVATION_DEV_PUBLIC_KEY: PublicKey = [");
    let public = issuer.public_key();
    for row in public.chunks(16) {
        let cells: Vec<String> = row.iter().map(|byte| format!("0x{byte:02x}")).collect();
        println!("    {},", cells.join(", "));
    }
    println!("];");
    Ok(())
}
