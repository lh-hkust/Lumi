//! Build script: tauri resource generation plus test-executable support.

/// The application manifest every Windows binary of this crate ships.
///
/// Two concerns live in it:
///
/// * **Common-Controls v6** — `muda` (through tauri's tray support)
///   imports `TaskDialogIndirect`, an export that only exists in
///   comctl32 v6. `tauri_build` embeds this dependency into the
///   application binary, so cargo-built test executables (which carry
///   no manifest at all) would bind comctl32 v5 and die at load time
///   with `STATUS_ENTRYPOINT_NOT_FOUND` — the same manifest is
///   therefore linked into test executables as well.
/// * **`longPathAware`** — the T 1.6 handoff: the naming engine caps
///   full paths at [`MAX_TOTAL_PATH_BYTES`] = 1023 bytes
///   (`storage::naming`), far beyond Windows' traditional `MAX_PATH`
///   of 260. The manifest opt-in (Windows 10 1607+) is the
///   application-side declaration that lifts the limit; it takes
///   effect together with the machine policy
///   (`HKLM\SYSTEM\CurrentControlSet\Control\FileSystem\LongPathsEnabled`,
///   default-on in current Windows 11 builds). Even below that, Rust
///   std transparently switches long absolute paths to the `\\?\`
///   verbatim form, so the declaration is belt-and-braces for std
///   callers — but the app must not depend on that std behavior alone.
///
/// [`MAX_TOTAL_PATH_BYTES`]: storage::naming::MAX_TOTAL_PATH_BYTES
const APP_MANIFEST: &str = r#"<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <dependency>
    <dependentAssembly>
      <assemblyIdentity
        type="win32"
        name="Microsoft.Windows.Common-Controls"
        version="6.0.0.0"
        processorArchitecture="*"
        publicKeyToken="6595b64144ccf1df"
        language="*"
      />
    </dependentAssembly>
  </dependency>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <longPathAware xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">true</longPathAware>
    </windowsSettings>
  </application>
</assembly>
"#;

fn main() {
    // `tauri_build::build()` plus our app-manifest override: the same
    // failure handling as the `build()` it replaces (including the
    // unknown-field upgrade hint), the same default attributes — the
    // only difference is the manifest, which tauri-build would
    // otherwise take from its own windows-app-manifest.xml
    // (Common-Controls, no longPathAware).
    let windows = tauri_build::WindowsAttributes::new().app_manifest(APP_MANIFEST);
    if let Err(error) =
        tauri_build::try_build(tauri_build::Attributes::default().windows_attributes(windows))
    {
        let error = format!("{error:#}");
        println!("{error}");
        if error.starts_with("unknown field") {
            print!(
                "found an unknown configuration field. This usually means that you are using \
                 a CLI version that is newer than `tauri-build` and is incompatible. "
            );
            println!(
                "Please try updating the Rust crates by running `cargo update` in the Tauri app folder."
            );
        }
        std::process::exit(1);
    }
    mirror_webview2_loader_into_deps();
    activation_build_config();
    update_build_config();
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_test_manifest();
    }
}

/// The update lane's build-time variables (T 4.5 / FR-SH-06): the two
/// channel endpoints and the updater public key. Unlike the activation
/// configuration these never fail a build — a missing value degrades
/// to the placeholder endpoint / no update lane inside
/// `src/app/update`, the safe default (a check that cannot verify a
/// signature must not download one). Declared for rebuild so a value
/// change produces a new binary; debug builds read their own runtime
/// variables instead (the A1 rule) and never consult these.
fn update_build_config() {
    for variable in [
        "LUMICATCH_UPDATE_BETA_ENDPOINT",
        "LUMICATCH_UPDATE_STABLE_ENDPOINT",
        "LUMICATCH_UPDATER_PUBLIC_KEY",
    ] {
        println!("cargo:rerun-if-env-changed={variable}");
    }
}

/// The activation build decision, shared verbatim with the crate
/// (T 4.6 / FR-SH-09 ACT-05). The file is the crate's own module source,
/// so the rule that fails a build here and the rule the crate's unit
/// tests pin are one and the same.
///
/// The include is wrapped in a module because the inner documentation at
/// the top of the file is only legal at a module's head.
mod activation_build_config {
    include!("src/app/activation/build_config.rs");
}

/// Resolves what this build embeds for activation and hands it to the
/// crate through `cargo:rustc-env`.
///
/// cargo's `PROFILE` is `release` for the release profile; every other
/// profile is treated as a debug build — the least privileged reading
/// (the pre-release scope, the development key only, the environment
/// ignored). A release build with an unusable configuration fails the
/// build with the name of the variable to fix.
fn activation_build_config() {
    use activation_build_config::{
        debug_build, release_build, RELEASE_CHANNEL_ENV, RELEASE_PUBLIC_KEY_ENV,
    };

    println!("cargo:rerun-if-env-changed={RELEASE_CHANNEL_ENV}");
    println!("cargo:rerun-if-env-changed={RELEASE_PUBLIC_KEY_ENV}");
    let release = std::env::var("PROFILE").as_deref() == Ok("release");
    let config = if release {
        release_build(
            std::env::var(RELEASE_CHANNEL_ENV).ok().as_deref(),
            std::env::var(RELEASE_PUBLIC_KEY_ENV).ok().as_deref(),
        )
        .unwrap_or_else(|message| {
            panic!("the activation build configuration is invalid: {message}");
        })
    } else {
        debug_build()
    };
    println!(
        "cargo:rustc-env=LUMICATCH_ACTIVATION_BUILD_SCOPE={}",
        config.scope
    );
    let key: String = config
        .release_public_key
        .map(|key| key.iter().map(|byte| format!("{byte:02x}")).collect())
        .unwrap_or_default();
    println!("cargo:rustc-env=LUMICATCH_ACTIVATION_RELEASE_PUBLIC_KEY={key}");
}

/// `tauri_build::build()` places `WebView2Loader.dll` next to the main
/// binary in `target/<profile>/`, but `cargo test` binaries live in
/// `target/<profile>/deps/` and the Windows loader never searches the
/// parent directory — unit tests then die with STATUS_ENTRYPOINT_NOT_FOUND
/// before `main` runs. Mirror the DLL into `deps/` so test binaries can
/// resolve it. No-op on non-Windows hosts and when the DLL has not been
/// placed yet; a failed copy only downgrades to the loader error and is
/// reported on stderr, never failing the build.
fn mirror_webview2_loader_into_deps() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    // OUT_DIR = <target>/<profile>/build/<pkg>-<hash>/out
    let profile_dir = match std::env::var("OUT_DIR").ok().and_then(|out_dir| {
        std::path::Path::new(&out_dir)
            .ancestors()
            .nth(3)
            .map(std::path::Path::to_path_buf)
    }) {
        Some(profile_dir) => profile_dir,
        None => return,
    };
    let source = profile_dir.join("WebView2Loader.dll");
    let deps_dir = profile_dir.join("deps");
    if !source.is_file() || !deps_dir.is_dir() {
        return;
    }
    if let Err(error) = std::fs::copy(&source, deps_dir.join("WebView2Loader.dll")) {
        eprintln!(
            "warning: could not mirror WebView2Loader.dll into deps/ ({error}); \
             cargo test binaries may fail to load"
        );
    }
}

/// Compiles a manifest resource and links it into test executables.
///
/// The `.rc` and `.xml` are generated into `OUT_DIR` (windres resolves the
/// referenced manifest through its `--include-dir`).
///
/// **Toolchain split** — the application binary already receives the same
/// manifest from `tauri_build` (line 55, via
/// `WindowsAttributes::app_manifest`). Test executables (unit, integration,
/// doc) link `muda` through feature unification of the `tauri`
/// dev-dependency and need Common-Controls v6 at load time — without the
/// manifest they die with `STATUS_ENTRYPOINT_NOT_FOUND`.
///
/// * On **MinGW** (`target_env = "gnu"`): `compile_for_everything` is safe —
///   the GNU linker silently tolerates the duplicate manifest on the main
///   binary. This is the only directive that covers the lib unit-test binary.
/// * On **MSVC** (`target_env = "msvc"`): `compile_for_everything` causes
///   `CVT1100: duplicate resource` because `link.exe` enforces resource-id
///   uniqueness. `compile_for_tests` is used instead — it covers integration
///   and doc tests but misses the lib unit-test binary (a known limitation;
///   the primary MSVC path is `cargo build --release`, not `cargo test`).
fn embed_test_manifest() {
    let out_dir = std::path::PathBuf::from(
        std::env::var("OUT_DIR").expect("OUT_DIR is always set for build scripts"),
    );
    let manifest = out_dir.join("test-manifest.xml");
    std::fs::write(&manifest, APP_MANIFEST).expect("write test-manifest.xml");

    // 1 = resource id, 24 = RT_MANIFEST.
    let rc = out_dir.join("test-manifest.rc");
    std::fs::write(&rc, "1 24 \"test-manifest.xml\"\n").expect("write test-manifest.rc");

    #[cfg(target_env = "msvc")]
    {
        // MSVC link.exe rejects duplicate resources — tauri_build already
        // embeds the manifest into the main binary. Use compile_for_tests
        // to scope the resource to test targets only.
        let _ = embed_resource::compile_for_tests(&rc, embed_resource::NONE);
    }
    #[cfg(not(target_env = "msvc"))]
    {
        // MinGW ld silently tolerates the duplicate — use the unscoped
        // directive so the lib unit-test binary also receives the manifest.
        let _ = embed_resource::compile_for_everything(&rc, embed_resource::NONE);
    }
}
