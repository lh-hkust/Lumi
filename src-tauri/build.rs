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
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_test_manifest();
    }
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
/// referenced manifest through its `--include-dir`). The link argument is
/// unscoped: test-target-scoped arguments (`compile_for_tests`) miss the
/// lib unit-test binary, which also links `muda` through feature
/// unification of the `tauri` dev-dependency. For the application binary
/// the extra manifest is redundant but harmless — it is identical to the
/// one `tauri_build` now embeds from [`APP_MANIFEST`] (Common-Controls v6
/// plus `longPathAware`), so resource duplication has no observable
/// effect. Test executables get the same `longPathAware` declaration the
/// app ships, keeping the T 1.7 storage tests (which place files below
/// paths the naming engine allows up to 1023 bytes) on the same footing
/// as production.
fn embed_test_manifest() {
    let out_dir = std::path::PathBuf::from(
        std::env::var("OUT_DIR").expect("OUT_DIR is always set for build scripts"),
    );
    let manifest = out_dir.join("test-manifest.xml");
    std::fs::write(&manifest, APP_MANIFEST).expect("write test-manifest.xml");

    // 1 = resource id, 24 = RT_MANIFEST.
    let rc = out_dir.join("test-manifest.rc");
    std::fs::write(&rc, "1 24 \"test-manifest.xml\"\n").expect("write test-manifest.rc");

    let _ = embed_resource::compile_for_everything(&rc, embed_resource::NONE);
}
