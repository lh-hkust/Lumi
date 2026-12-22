import java.util.Properties
import org.jetbrains.kotlin.gradle.dsl.JvmTarget

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
    id("rust")
}

val tauriProperties = Properties().apply {
    val propFile = file("tauri.properties")
    if (propFile.exists()) {
        propFile.inputStream().use { load(it) }
    }
}

// Release signing (LumiCatch T 6.2 / FR-MD-02-H2 — release-process secret rule):
// every signing input comes from the environment of the machine that runs the
// release build; the keystore file, its alias and its passwords never enter the
// repository. With any of the four variables unset the release build type has
// NO signing config, so Gradle emits the usual unsigned artifacts
// (app-release-unsigned.apk / .aab) instead of silently signing with a key
// found on disk. Dev (debug) builds use the Android debug key as before.
val signingEnv = mapOf(
    "storeFile" to System.getenv("LUMICATCH_ANDROID_KEYSTORE_PATH"),
    "storePassword" to System.getenv("LUMICATCH_ANDROID_KEYSTORE_PASSWORD"),
    "keyAlias" to System.getenv("LUMICATCH_ANDROID_KEY_ALIAS"),
    "keyPassword" to System.getenv("LUMICATCH_ANDROID_KEY_PASSWORD"),
)
val hasReleaseSigning = signingEnv.values.all { !it.isNullOrBlank() }

android {
    // Toolchain baseline pinned to this project's verified developer machine
    // (T 6.2; contributing.zh-CN.md「移动构建工具链」):
    //   - NDK r30 LTS 30.0.16248370 — the Rust Android targets link against it
    //     (the Tauri CLI reads the same version from NDK_HOME);
    //   - compileSdk / targetSdk 36 — the Android 16 platform this baseline
    //     was verified with. The Tauri 2.13.1 template ships 37; the project
    //     pins 36 until a 37 platform has been through the release ladder.
    //   - buildToolsVersion 36.1.0 — AGP 9.5.2 defaults to build-tools 36.0.0;
    //     the baseline machine ships 36.1.0 / 37.0.0 (-sdkDownload is not an
    //     option on a network that cannot reach dl.google.com).
    buildToolsVersion = "36.1.0"
    ndkVersion = "30.0.16248370"
    compileSdk = 36
    // Tauri maps a `../` bundle resource (sign_config.toml) onto the `assets/_up_/`
    // directory — and aapt's DEFAULT ignore pattern drops every directory starting
    // with an underscore (`<dir>_*`), so the resource silently never reaches the
    // APK. The Tauri CLI does not override the pattern (verified 2.13.1); restate
    // the default minus that one pattern so `_up_/` is packaged.
    // Default: !.svn:!.git:!.ds_store:!*.scc:.*:<dir>_*:!CVS:!thumbs.db:!picasa.ini:!*~
    androidResources {
        ignoreAssetsPattern =
            "!.svn:!.git:!.ds_store:!*.scc:.*:!CVS:!thumbs.db:!picasa.ini:!*~"
    }
    namespace = "com.lumicatch.app"
    defaultConfig {
        manifestPlaceholders["usesCleartextTraffic"] = "false"
        applicationId = "com.lumicatch.app"
        // Minimum API: the template's 24 (Android 7.0). The web UI needs a
        // Chromium-based System WebView with container queries / oklch
        // (Chromium 105+ / 111+); the System WebView on Android 7-9 devices is
        // frozen at an older Chromium, so those devices render the degraded
        // @supports fallbacks (D8 ruling). Raising minSdk is a product ruling
        // (T 6.5), not this task's.
        minSdk = 24
        targetSdk = 36
        versionCode = tauriProperties.getProperty("tauri.android.versionCode", "1").toInt()
        versionName = tauriProperties.getProperty("tauri.android.versionName", "1.0")
    }
    signingConfigs {
        if (hasReleaseSigning) {
            create("release") {
                storeFile = file(signingEnv["storeFile"]!!)
                storePassword = signingEnv["storePassword"]
                keyAlias = signingEnv["keyAlias"]
                keyPassword = signingEnv["keyPassword"]
            }
        }
    }
    buildTypes {
        getByName("debug") {
            manifestPlaceholders["usesCleartextTraffic"] = "true"
            isDebuggable = true
            isJniDebuggable = true
            isMinifyEnabled = false
            packaging {
                jniLibs.keepDebugSymbols.add("*/arm64-v8a/*.so")
                jniLibs.keepDebugSymbols.add("*/armeabi-v7a/*.so")
                jniLibs.keepDebugSymbols.add("*/x86/*.so")
                jniLibs.keepDebugSymbols.add("*/x86_64/*.so")
            }
        }
        getByName("release") {
            if (hasReleaseSigning) {
                signingConfig = signingConfigs.getByName("release")
            }
            optimization {
               enable = true
            }
            proguardFiles(
                *fileTree(".") {
                  include("**/*.pro")
                  exclude("build/**")
                }.files.toTypedArray()
            )
        }
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_1_8
        targetCompatibility = JavaVersion.VERSION_1_8
    }
    buildFeatures {
        buildConfig = true
    }
}

kotlin {
    compilerOptions {
        jvmTarget = JvmTarget.JVM_1_8
    }
}

rust {
    rootDirRel = "../../../"
}

dependencies {
    implementation("androidx.webkit:webkit:1.14.0")
    implementation("androidx.appcompat:appcompat:1.7.1")
    implementation("androidx.activity:activity-ktx:1.10.1")
    implementation("com.google.android.material:material:1.12.0")
    implementation("androidx.lifecycle:lifecycle-process:2.10.0")
    testImplementation("junit:junit:4.13.2")
    androidTestImplementation("androidx.test.ext:junit:1.1.4")
    androidTestImplementation("androidx.test.espresso:espresso-core:3.5.0")
}

apply(from = file("tauri.build.gradle.kts"))
