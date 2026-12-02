# AGENTS.md

LumiCatch（拾光）：桌面端多媒体作品下载器。用户粘贴链接，应用跨平台采集、增量归档到本地。
贯穿一切变更的原则：**让下载静默、让管理可信、让 UI 不阻塞。**

## Facts that change how you edit

- **纯 Rust 单进程**：Tauri v2 + Rust 核心引擎，无 Python、无 sidecar、无额外端口。签名算法是 Rust 原生实现，盐值从 `sign_config.toml` 加载，换盐改配置文件即可。
- **Cookie 获取用 Tauri WebView**，不依赖 Playwright。Cookie 加密存储在 SQLite，不以明文落盘。
- **后台任务不阻塞 UI**：所有耗时操作走 tokio 异步，UI 通过 Tauri IPC 获取进度。下载/签名/文件 I/O 永远不在渲染线程执行。
- **平台插件是唯一扩展点**：新平台 = 新 `PlatformDownloader` trait 实现 + URL 解析器，不改核心下载/存储/队列逻辑。

## Commands

```bash
./scripts/check.sh         # 提交前全量检查（clippy + fmt + test + build）
./scripts/dev.sh           # 开发模式启动（tauri dev）
./scripts/build.sh         # 生产构建（NSIS / DMG）
```

> 脚本封装了完整命令链。如需单独执行某一步，脚本内注释了拆分命令。

## Design stance

1. **静默优先**：关闭窗口 = 最小化到托盘，不退出。仅托盘运行时内存 <80MB、CPU <1%。
2. **增量是默认**：所有批量下载默认增量（SQLite 判重 + 磁盘文件校验）。
3. **签名盐值是配置**：`sign_config.toml` 外部化，换盐改配置无需重新编译。

## Do not

- 引入 Python 运行时或任何 sidecar 进程。
- 硬编码签名盐值——从 `sign_config.toml` 加载。
- 日志输出 Cookie/Token 明文——走 `redact` 过滤。
- `git add .` / `git add -A`——必须暂存特定文件，避免误提交临时文件和构建产物。
- 直接推送 `main`——所有变更走 PR + Squash Merge。
- 碰付费/DRM 加密内容——检测到即拒绝下载并提示用户。

## Go deeper

| Task | Start here |
|---|---|
| 架构总览 | [architecture.md](docs/explanation/architecture.md) |
| 技术选型决策 | [tech-stack-decision.md](docs/explanation/tech-stack-decision.md) |
| 签名引擎设计 | [sign-engine-design.md](docs/explanation/sign-engine-design.md) |
| 数据模型与存储 | [data-model.md](docs/explanation/data-model.md) |
| 设计系统与 UI 原则 | [design-principles.md](docs/explanation/design-principles.md) |
| 缺陷审查方法论 | [audit-methodology.md](docs/explanation/audit-methodology.md) |
| 贡献规范（人类） | [CONTRIBUTING.md](CONTRIBUTING.md) → [contributing.zh-CN.md](docs/contributing/contributing.zh-CN.md) |
| 文档结构说明 | [docs/README.md](docs/README.md) |
| 立项期决策归档 | [decisions/README.md](docs/archive/decisions/README.md) |
