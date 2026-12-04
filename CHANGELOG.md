# Changelog / 更新日志

All notable changes to this project are documented here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versioning follows [SemVer](https://semver.org/).

本项目的所有重要变更记录于此。格式遵循 [Keep a Changelog](https://keepachangelog.com/en/1.1.0/)，版本号遵循语义化版本。

## [Unreleased] / [未发布]

- Nothing yet — M2 batch and incremental is the next phase.
- 暂无——下一阶段为 M2 批量与增量。

## [0.2.0] - 2026-12-04

Second milestone (M1 "paste-and-collect"): the single-work download pipeline is live end-to-end — paste a douyin share link, press Enter, and the watermark-free file lands on disk with SQLite + Manifest dual writes, while paid/DRM content is refused and the UI never blocks.

第二个里程碑（M1「粘贴即收藏」）：单作品下载管线端到端打通——粘贴抖音分享链接、回车，无水印文件落盘并 SQLite + Manifest 双写；付费/DRM 内容拒绝；UI 全程不阻塞。

### Added / 新增

- **Platform plugin mechanism / 平台插件机制**（T 1.1, FR-PL-06）：`PlatformAdapter` async trait + `AdapterRegistry` (the single file a new platform onboarding touches) + platform-agnostic contract types (`TargetKind` 7 kinds, `ParsedTarget`, `WorkMeta` with per-media `watermarked` marks and the audit-only `raw_json: AuditPayload`, `PageBatch`/`PageCursor`, `AdapterError` 9 ACL variants with stable `errors.<code>` i18n keys, `CapabilityFlags`, `AdapterSession` with redacted Debug); 21-test mock-adapter contract suite — four core contexts (scheduler / acquisition / library / account) + app/ui zero change. 平台插件机制：trait + 注册表 + 平台无关契约类型 + mock 适配器契约测试套件；四核心上下文零改动。
- **Sign engine / 签名引擎**（T 1.2, FR-PL-01 支撑项）：douyin's four signature algorithms (websign / XBogus / XGorgon / ABogus) + ms_token, ported to Rust natively from the MIT reference (jiji262/douyin-downloader); 39 golden vectors byte-exact (independently re-verified); salt externalized to `sign_config.toml` (swap without recompile); `SignConfig` lookup chain with explicit errors. 四套签名 + ms_token Rust 原生移植；39 条 golden 向量逐字节一致；盐值外部化配置文件。
- **Douyin URL parser / 抖音 URL 解析器**（T 1.3, FR-DL-01 识别）：table-driven recognition of six link shapes (short link 302 expansion / video / gallery / profile / collection / music) in ≤1s on the synchronous fast path; short-link failure enums (NotARedirect / MissingLocation / RedirectLoop); collection/music links return a distinct `DeferredTarget` (recognized but deferred to the batch version). 表驱动识别六类链接；短链展开四类失败枚举；合集/音乐页区分度延迟结果。
- **Douyin metadata collector / 抖音元数据采集**（T 1.4, FR-DL-10/11）：dual-chain metadata collection (Web first, App/X-Gorgon fallback); `charge_info.is_charge_content` → `PaidContent` rejection; `video.is_need_set_cookie` → `DrmContent` rejection (AGENTS.md red line); unwatermarked `play_addr` preferred; raw JSON audit retention (redacted). 双链路元数据采集；付费/DRM 检测即拒绝；无水印优先；原始 JSON 审计留存。
- **Streaming downloader / 流式下载器**（T 1.5, FR-DL-01 下载）：reqwest streaming with 256KB chunks, Range resume, connect timeout 15s, read-gap watchdog 60s, throughput floor 20KB/s (PCDN slow-node abandonment), `.part` → atomic rename; FB-01 throttled byte progress; 21 offline integration tests + 22 unit tests. 流式下载器：分块/续传/超时/吞吐地板/原子重命名/进度节流。
- **Naming template engine / 命名模板引擎**（T 1.6, FR-LB-02）：pure-function naming engine — LIB-DIR-01 ten-variable whitelist, LIB-DIR-02 sanitization (illegal chars / Windows reserved names / UTF-8-safe truncation keeping the work_id tail), LIB-DIR-03 path determinism (UTC+8 fixed date, no clock/random); 13,000-assertion property test with a fixed seed. 命名模板引擎：十变量白名单/清洗/截断/路径确定性；13,000 断言属性测试。
- **Three-layer library storage / 三层存储**（T 1.7, FR-LB-01/03）：`register_work` with INV-LIB-05 order (verify → transactional SQLite registration → append-only Manifest projection); INV-LIB-01 uniqueness (composite key + ON CONFLICT); five-window crash-injection matrix (no half-registration); 8-way concurrent single registration; `rebuild_manifest` recovery; register/rebuild full mutual exclusion (deterministic lock-coverage witness); Windows `longPathAware` manifest enabled. 三层存储双写：INV-LIB-05 顺序不变式/唯一性/崩溃注入矩阵/并发登记/恢复重建/长路径清单。
- **Single-work pipeline / 单作品执行管线**（T 1.8, FR-DL-01/08/09）：`DownloadOptions` value object (frozen at run creation per UL #10); pipeline orchestration (parse → collect → paid/DRM refusal → download → register); quality selection (highest default, fallback records actual tier across all three layers via 003 migration); content-switch matrix; watermark facts persisted on the default path (lead ruling path A); 16 bilingual `errors.*` i18n keys; thin IPC commands. 选项快照/管线编排/画质选择/内容开关/水印事实三层落库/错误 i18n。
- **J1 smart-bar UI & WebView login / 智能条 UI 与 WebView 登录**（T 1.9, J1 + FR-AC-01）：library page as the home — global Ctrl+V paste, inline preview card (cover/title/author/type badge), options drawer, in-progress byte progress, done toast ("已收藏 · 打开文件夹"); E1 inline error (no modal), E2 paid mark + disabled button; WebView login window with native `cookies_for_url` (no Playwright/sidecar), AES-256-GCM per-record encryption (OS credential vault master key + HKDF), redacted Debug, `aborted` state with no ghost account; vitest 17 journey-state scenarios; L4 screenshots archived. J1 全旅程 UI；WebView 原生 Cookie 读取；AES-GCM 加密入库；17 场景前端测试；L4 截图归档。

### Notes / 说明

- 328 Rust tests + 17 frontend tests; acceptance evidence (L4 screenshots) archived in the external spec project `phases/evidence/m1/`. Rust 测试 328 项 + 前端测试 17 项；L4 截图归档于外部规格项目。
- L5 real-link smoke test is a manual milestone-end step (not in CI). L5 真实链路冒烟为里程碑末手动步骤（不进 CI）。
- Three lead rulings recorded in the codebase: DRM marker = `is_need_set_cookie` rejection (AGENTS.md red line over reference behavior); real msToken fetch deferred (fallback shape + session cookie first); `answered-empty` → `TargetNotFound`. 三项主控裁决已记录：DRM 标记拒绝/真实 msToken 缓做/空答映射。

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
