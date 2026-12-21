import { readFileSync } from "node:fs";
import { fileURLToPath, URL } from "node:url";

import tailwindcss from "@tailwindcss/vite";
import react from "@vitejs/plugin-react";
import { configDefaults } from "vitest/config";
import { defineConfig } from "vite";

// The about section's version (T U.15): `package.json`'s `version`,
// inlined at build time — the release process keeps it in step with
// `src-tauri/tauri.conf.json` and `src-tauri/Cargo.toml`. Read as plain
// JSON so the config stays a plain Node module.
const packageJson = JSON.parse(
  readFileSync(new URL("./package.json", import.meta.url), "utf8"),
) as { version?: unknown };
const appVersion = typeof packageJson.version === "string" ? packageJson.version : "";

// https://vite.dev/config/
export default defineConfig({
  plugins: [react(), tailwindcss()],
  resolve: {
    alias: {
      "@": fileURLToPath(new URL("./src", import.meta.url)),
    },
  },
  clearScreen: false,
  server: {
    // Tauri requires a fixed dev server port; `localhost` (not 127.0.0.1)
    // because local proxies may intercept loopback IP requests.
    host: "localhost",
    port: 1420,
    strictPort: true,
    watch: {
      // Vite watches the frontend only; Rust lives in src-tauri.
      ignored: ["**/src-tauri/**"],
    },
  },
  envPrefix: ["VITE_", "TAURI_ENV_"],
  define: {
    // Consumed by src/app-info.ts (the about section); typed in src/vite-env.d.ts.
    __APP_VERSION__: JSON.stringify(appVersion),
  },
  build: {
    target: process.env.TAURI_ENV_PLATFORM === "windows" ? "chrome105" : "safari13",
    // Vite 8 ships oxc instead of esbuild; esbuild would be an extra dep.
    minify: process.env.TAURI_ENV_DEBUG ? false : "oxc",
    sourcemap: !!process.env.TAURI_ENV_DEBUG,
  },
  test: {
    // Two complementary environments (M7 T7.1, DR-1 closure). The default
    // stays `node`: the SSR `renderToString` smoke suite + the controller
    // table tests run there unchanged. Real-DOM interaction tests opt into
    // jsdom per file with a `// @vitest-environment jsdom` docblock (jsdom is
    // a devDependency); no global environment switch, so the SSR lane is
    // never disturbed. jsdom ships no `window.matchMedia`, so those files
    // polyfill it in `beforeAll` (the theme provider's OS-follow effect).
    //
    // Parallel git worktrees (`.worktrees/<task>/`) are full checkouts with
    // their own `node_modules`; their test files reach this root's run only
    // by accident — the `@` alias resolves against THIS checkout, so they
    // import the wrong sources and fail spuriously. Each checkout runs its
    // own check chain, so discovery here stays inside this checkout. The
    // defaults are kept (overriding `exclude` replaces them, not appends).
    exclude: ["**/.worktrees/**", ...configDefaults.exclude],
  },
});
