# AGENTS.md

LumiCatch（拾光）：桌面端社交平台作品收藏器。用户粘贴链接，应用跨平台采集、归档到本地收藏库。
贯穿一切变更的原则：**让下载静默、让管理可信、让 UI 不阻塞。**

## Facts that change how you edit

- **纯 Rust 单进程**：Tauri v2 + Rust 核心引擎，无 Python、无 sidecar、无额外端口。签名算法是 Rust 原生实现，盐值从 `sign_config.toml` 加载，换盐改配置文件即可。
- **Cookie 获取用 Tauri WebView**，不依赖 Playwright。Cookie 加密存储在 SQLite，不以明文落盘。
- **后台任务不阻塞 UI**：所有耗时操作走 tokio 异步，UI 通过 Tauri IPC 获取进度。下载/签名/文件 I/O 永远不在渲染线程执行。
- **平台插件是唯一扩展点**：新平台 = 新 `PlatformAdapter` trait 实现 + URL 解析器，不改核心下载/存储/队列逻辑。

## Commands

```bash
./scripts/check.sh         # pre-commit full check (9 steps, see below)
./scripts/dev.sh           # dev mode (tauri dev)
./scripts/build.sh         # production build (NSIS / DMG)
```

The check chain is **9 steps** — every step must pass; any failure stops the chain:

1. `cargo fmt --check` — format check
2. `cargo clippy --all-targets -- -D warnings` — lint
3. `cargo test` — Rust unit/integration tests
4. `cargo build` — Rust build
5. `pnpm lint` — frontend lint (eslint .)
6. `pnpm build` — frontend build (tsc -b && vite build)
7. `pnpm test` — frontend tests (vitest run)
8. i18n gate (`check-i18n.sh`)
9. artifact fake-data gate (`check-artifact.sh`)

> The script wraps the full chain. Split commands for individual steps are in the script header comments.
> Windows PowerShell uses the `.ps1` variant (same behavior); both entry points must be kept in sync when the check chain changes.

## Verification evidence

- Any "fixed / verified" claim must bind to **reproducible evidence**: a test name
  (vitest / `cargo test` output), a screenshot file path, or a command output.
  **No evidence = not fixed**; the PR is treated as incomplete.
- `./scripts/check.sh` passing green is a **minimum threshold, not a sufficient
  condition**. UI changes must attach per-route screenshots that include at
  least: empty state, normal state, and one **hostile state** (missing DTO field /
  failed response). Fixture seed states (happy path) do not count as evidence.

## Release & dependency red lines

- No release without the full gate ladder (L1–L6) and its evidence table — trigger criteria and abort/rollback rules live in the 自主发布治理 chapter of [release-process.md](docs/explanation/release-process.md).
- A lockfile travels with its manifest in the same commit; dependency upgrades follow the R1–R4 ladder of [dependency-governance.md](docs/explanation/dependency-governance.md).

## Design stance

1. **极低资源消耗**
2. **静默无干扰**: 对用户的前台任务干扰极小，根据主机负载自适应调节并发
3. **增量是默认**：所有批量下载默认增量（数据库判重 + 磁盘文件校验）。
3. **配置与源码分离**：签名盐值是配置 `sign_config.toml` 外部化，换盐改配置无需重新编译。

## Do not

- 引入 Python 运行时或任何 sidecar 进程。
- 硬编码签名盐值——从 `sign_config.toml` 加载。
- 日志输出 Cookie/Token 明文——走 `redact` 过滤。
- `git add .` / `git add -A`——必须暂存特定文件，避免误提交临时文件和构建产物。
- 在 `main` 分支直接提交——必须走特性分支 + PR + Squash Merge。
- Squash 合并后不做完整性断言就清理分支——先跑内容级 diff 断言（分支引入变更 ⊆ 合入内容），再打 `merged/` 标签并删除分支（流程见贡献规范"合并策略"）。
- 用 `127.0.0.1` 做浏览器测试——本机代理可能拦截，使用 `localhost`。
- 碰付费/DRM 加密内容——检测到即拒绝下载并提示用户。
- Dev seeds (`LUMICATCH_DEV_*_SEED`) writing into the real `app_data_dir` — redirect
  `LUMICATCH_DATA_DIR` to a sandbox directory first.
- Release artifacts (`dist/` and release binaries) containing `fixture` / `mock` / 样例
  wording — the artifact fake-data gate must block the release.
- Closing a user-reported defect without registering an Issue and recording it in
  CHANGELOG — verbal-only closure is prohibited. When CodeHub is unreachable,
  register in the offline issue ledger first (phases/evidence/issue-ledger.md,
  per contributing.zh-CN.md「报告问题」) and migrate once the network window
  opens — a defect without a ledger row is not closed either.


## Go deeper

| Task | Start here |
|---|---|
| 架构总览 | [architecture.md](docs/explanation/architecture.md) |
| 技术选型决策 | [tech-stack-decision.md](docs/explanation/tech-stack-decision.md) |
| 签名引擎设计 | [sign-engine-design.md](docs/explanation/sign-engine-design.md) |
| 数据模型与存储 | [data-model.md](docs/explanation/data-model.md) |
| 设计系统与 UI 原则 | [design-principles.md](docs/explanation/design-principles.md) |
| 日志规范 | [logging-standards.md](docs/explanation/logging-standards.md) |
| 系统通知设计 | [notifications.md](docs/explanation/notifications.md) |
| 版本管理与发布流程 | [release-process.md](docs/explanation/release-process.md) |
| 依赖治理 | [dependency-governance.md](docs/explanation/dependency-governance.md) |
| 缺陷审查方法论 | [audit-methodology.md](docs/explanation/audit-methodology.md) |
| 贡献规范（人类） | [CONTRIBUTING.md](CONTRIBUTING.md) → [contributing.zh-CN.md](docs/contributing/contributing.zh-CN.md) |
| 文档结构说明 | [docs/README.md](docs/README.md) |
| 立项期决策归档 | [decisions/README.md](docs/archive/decisions/README.md) |
