//! Build script: tauri resource generation plus test-executable support.

/// Common-Controls v6 dependency for test executables.
///
/// Test binaries that link tauri's mock runtime (feature `test`) also link
/// `muda`, whose Windows code imports `TaskDialogIndirect` — an export that
/// only exists in comctl32 v6. `tauri_build` embeds this dependency into
/// the application binary, but cargo-built test executables carry no
/// manifest at all, so the loader would bind comctl32 v5 and the test exe
/// would die at load time with `STATUS_ENTRYPOINT_NOT_FOUND`. The same
/// manifest tauri-build ships for the app is therefore linked into test
/// executables as well.
const COMMON_CONTROLS_MANIFEST: &str = r#"<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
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
</assembly>
"#;

fn main() {
    tauri_build::build();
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
/// one `tauri_build` already embeds (Common-Controls v6 dependency), so
/// resource duplication has no observable effect.
fn embed_test_manifest() {
    let out_dir = std::path::PathBuf::from(
        std::env::var("OUT_DIR").expect("OUT_DIR is always set for build scripts"),
    );
    let manifest = out_dir.join("test-manifest.xml");
    std::fs::write(&manifest, COMMON_CONTROLS_MANIFEST).expect("write test-manifest.xml");

    // 1 = resource id, 24 = RT_MANIFEST.
    let rc = out_dir.join("test-manifest.rc");
    std::fs::write(&rc, "1 24 \"test-manifest.xml\"\n").expect("write test-manifest.rc");

    let _ = embed_resource::compile_for_everything(&rc, embed_resource::NONE);
}
