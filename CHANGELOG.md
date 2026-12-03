# Changelog / 更新日志

All notable changes to this project are documented here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versioning follows [SemVer](https://semver.org/).

本项目的所有重要变更记录于此。格式遵循 [Keep a Changelog](https://keepachangelog.com/en/1.1.0/)，版本号遵循语义化版本。

## [Unreleased] / [未发布]

- Nothing yet — M1 download engine is the next phase.
- 暂无——下一阶段为 M1 下载引擎。

## [0.1.0] - 2026-12-03

First milestone (M0 "trustworthy skeleton"): the application shell runs, the local gate is one command, and every later phase only layers business features onto this skeleton. No download/signing/storage business logic yet.

首个里程碑（M0「骨架可信」）：应用壳可运行、本地门禁一键可跑，此后各阶段只往骨架叠业务。本版本不含下载/签名/存储业务逻辑。

### Added / 新增

- **App shell / 应用壳**：Tauri v2 + React 19 + TypeScript + TailwindCSS v4 + shadcn/ui scaffold, one-screen navigation with five placeholder pages, 960×640 main window (min 800×560). 应用脚手架与一屏导航（五个占位页），主窗口 960×640（最小 800×560）。
- **Single instance / 单实例**（FR-SH-13）：a second launch focuses the existing main window and exits. 二次启动唤起已有主窗口并退出新进程。
- **Settings storage / 设置存储**（FR-SH-11 存储侧）：SQLite via rusqlite with a minimal numbered-migration framework (fail-fast, idempotent replay), typed settings API and IPC commands. SQLite 设置库与最小化编号迁移框架（失败即停、幂等重放），类型化读写 API 与 IPC 命令。
- **System tray & close-to-tray / 系统托盘与关闭到托盘**（FR-SH-01/02）：tray with a localized four-item menu (pause/resume and paste-and-collect are disabled placeholders), close hides to tray by default (`shell.close_behavior` can switch to exit), tray icon state slots reserved. 托盘常驻与本地化四项菜单（暂停/恢复与粘贴并收藏为禁用占位），默认关窗隐藏到托盘（可经设置改为退出），托盘图标状态位预留。
- **Logging / 日志**（FR-SH-10）：tracing pipeline with daily rolling files (`app-YYYY-MM-DD.log`), 30-day configurable retention cleanup, 10MB crash.log rollover, and a unified redaction filter (Cookie / msToken / UIFID / sessionid / API Key / URL token params → `[REDACTED]`) covering every output path. tracing 日志管道：按日落盘、可配置保留期清理、crash.log 轮转，统一脱敏过滤层覆盖全部输出路径。
- **Bilingual UI / 双语界面**（FR-SH-08）：i18next framework with zh-CN / en-US resources, instant switching persisted to the settings table, tray menu included; a locale-key parity and hardcoded-text gate ships in `scripts/check-i18n.sh`. i18next 双语框架，切换即时生效并持久化（含托盘菜单）；locale 键奇偶与硬编码文案门禁进入检查脚本。
- **Design system / 设计系统**：token / adapter / primitive three layers — semantic tokens (light + dark), `AppButton/AppInput/AppDialog/AppTable/AppSwitch/AppSelect` primitives enforced by an ESLint import restriction, instant theme switching persisted via settings, demo page for visual regression. 令牌/适配器/原语三层：语义令牌（深浅双主题）、六个 App\* 原语并经 ESLint 规则强制，主题即时切换并持久化，demo 页供视觉回归。
- **Settings page / 设置页**（FR-SH-11 UI 侧）：eight-section navigation (general and logs functional this phase), language / theme / log retention wired to the settings store, typed `get/set_setting_i64` IPC. 八分区设置页（本阶段通用与日志可用），语言/主题/日志保留天数落库，类型化 IPC。
- **Local gate / 本地门禁**：`scripts/check.sh` full chain — preflight, fmt, clippy (`--all-targets -D warnings`), cargo test, cargo build, pnpm build, i18n gate. check.sh 全量链：前置检测、fmt、clippy、测试、双侧构建与 i18n 门禁。
- **Test conventions / 测试约定**：fixture and golden-vector directory conventions documented under `src-tauri/tests/fixtures/`. fixture 与 golden 向量目录约定文档化。

### Notes / 说明

- Phase-4 plugins (autostart / updater / notification / clipboard-manager) are declared as dependencies but deliberately not registered. Phase 4 四插件已声明但未启用。
- Linux tray degradation is implemented (trayless mode + minimize-on-close + warning) but live Linux testing remains an external follow-up. Linux 托盘降级路径已实现，真实 Linux 实测待后续补充。
- 63 Rust tests; acceptance evidence for milestone M0 is archived in the external spec project. Rust 测试 63 项；M0 验收证据归档于外部规格项目。
