# Locale resources (i18n)

zh-CN is the default and fallback language; en-US is the second locale. Both
files must contain the **exact same recursive key set** — a key missing from
either language would render the raw key to the user. Parity is enforced by
[`scripts/check-i18n.sh`](../../scripts/check-i18n.sh), a step of
`scripts/check.sh` (wired in T 0.8).

## Key conventions

- Dot-separated, all lowercase, `snake_case` segments (segment casing matches
  the Rust error-enum values where applicable).
- Namespace prefixes:

| Prefix | Scope |
|--------|-------|
| `app.*` | App-level identity (brand title in the sidebar) |
| `nav.*` | Primary navigation labels — the five first-level pages (IA §1: 收藏/任务/账号/计划/设置) |
| `pages.<page>.*` | Per-page title and body copy |
| `settings.*` | Settings UI labels — section names and the real settings page's controls (T 0.8) |
| `actions.*` | Shared UI control labels reused across components (e.g. the AppDialog close/cancel buttons) |
| `tray.*` | Tray menu labels. Consumed by the Rust side (`src-tauri/src/app/tray.rs`) via `include_str!` on these very files — keep the path anchor comment there in sync when moving the locale files |
| `errors.*` | Error copy, keyed `errors.<code()>` — the all-lowercase snake_case code of the failing error enum (e.g. `errors.rate_limited`), one-to-one with the codes the acquisition pipeline reports (`core::acquisition::error::ALL_CODES` is the authoritative list; interaction spec §5) |

- Wording follows the ubiquitous language **中文列** (收藏 / 任务 / 账号 / 计划 /
  设置). User-visible verbs use 收藏 / 归档 / 整理 per the user-visible
  language mapping; a third wording is a defect.

## Language setting

- Supported values: `"zh-CN"` (default) and `"en-US"`, stored in the settings
  table under the key `ui.language` via the `get_setting` / `set_setting`
  IPC commands (T 0.3).
- Startup: `src/i18n.ts` reads the setting in `main.tsx` before the first
  render.
- Switching: `changeLanguage` applies immediately (react-i18next re-renders
  its subscribers), then the choice is persisted to the settings table.
- The typed key surface is declared in `src/i18next.d.ts` — `t()` calls with
  a missing key fail at compile time.

## Hardcoded-text gate

`scripts/check-i18n.sh` (Node core in `scripts/check-i18n.mjs`) runs two
checks:

1. Key parity — the zh-CN and en-US key sets must match recursively.
2. Hardcoded-text scan — no CJK characters and no user-visible English
   literals in `src/**/*.{ts,tsx,js,jsx}` outside the whitelist.

The whitelist mechanism (path prefixes plus a per-line escape hatch) is
documented in the header of `scripts/check-i18n.mjs`.
