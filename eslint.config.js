import js from "@eslint/js";
import prettier from "eslint-config-prettier";
import reactHooks from "eslint-plugin-react-hooks";
import reactRefresh from "eslint-plugin-react-refresh";
import globals from "globals";
import tseslint from "typescript-eslint";

export default tseslint.config(
  {
    // Build outputs only. `src-tauri/target/` joined the list with the
    // Android cross-build (T 6.2): cargo writes extensionless binary assets
    // under target/<triple>/build/*/out/tauri-codegen-assets/ and ESLint 10
    // lints extensionless files by default, so the frontend lint step was
    // parsing them as JavaScript. dist-mobile/ is the T 6.1 mobile frontend
    // lane — the same shape as dist/.
    ignores: ["dist/", "dist-mobile/", "src-tauri/target/", ".worktrees/"],
  },
  {
    files: ["**/*.{ts,tsx}"],
    extends: [js.configs.recommended, ...tseslint.configs.recommended],
    languageOptions: {
      ecmaVersion: 2022,
      globals: globals.browser,
    },
    plugins: {
      "react-hooks": reactHooks,
      "react-refresh": reactRefresh,
    },
    rules: {
      // Pin the two v5-era core rules instead of spreading
      // reactHooks.configs["recommended-latest"].rules: the v6/v7
      // "recommended" presets grew to 16 React-Compiler-grade rules
      // (purity, refs, set-state-in-effect, ...) that fire on this
      // codebase's established patterns (e.g. the stateRef bridge in
      // tasks-page.tsx, the media-query listener in theme-provider.tsx).
      // Adopting those rules requires deliberate refactoring and stays
      // out of dependency-upgrade PRs; revisit with a dedicated change.
      "react-hooks/rules-of-hooks": "error",
      "react-hooks/exhaustive-deps": "warn",
      "react-refresh/only-export-components": "warn",
    },
  },
  {
    // Design-system boundary (T 0.6, docs/explanation/design-principles.md):
    // pages and layouts compose App* primitives from @/components/app/* and
    // must never import the base layer in src/components/ui/* directly —
    // that layer is the adapter's own consumer surface. AppSelect (T 0.8)
    // extends the same rule: its base is a styled native <select>
    // (ui/select.tsx), and pages still only see the App* adapter.
    files: ["src/pages/**/*.{ts,tsx}", "src/layouts/**/*.{ts,tsx}"],
    rules: {
      "no-restricted-imports": [
        "error",
        {
          patterns: [
            {
              group: ["@/components/ui", "@/components/ui/*", "@/components/ui/**"],
              message:
                "Pages and layouts must use App* primitives from @/components/app/* (three-layer rule, docs/explanation/design-principles.md).",
            },
          ],
        },
      ],
    },
  },
  {
    // ESLint config itself runs in Node, not the browser.
    files: ["eslint.config.js"],
    languageOptions: {
      globals: globals.node,
    },
  },
  // Prettier formatting rules must come last.
  prettier,
);
