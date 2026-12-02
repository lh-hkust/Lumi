# AGENTS.md

LumiCatch（拾光）：桌面端社交平台作品收藏器。用户粘贴链接，应用跨平台采集、归档到本地收藏库。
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

1. **极低资源消耗**
2. **静默无干扰**: 对用户的前台任务干扰极小，根据主机负载自适应调节并发
3. **增量是默认**：所有批量下载默认增量（数据库判重 + 磁盘文件校验）。
3. **配置与源码分离**：签名盐值是配置 `sign_config.toml` 外部化，换盐改配置无需重新编译。

## Do not

- 引入 Python 运行时或任何 sidecar 进程。
- 硬编码签名盐值——从 `sign_config.toml` 加载。
- 日志输出 Cookie/Token 明文——走 `redact` 过滤。
- 发明统一语言之外的业务术语——先在 [ubiquitous-language.md](docs/domain/ubiquitous-language.md) 入表，再写码。
- 绕过规格实现"代码特例"——发现规则冲突先修 `docs/domain/` 或 `docs/product/feature-spec/` 文档。
- `git add .` / `git add -A`——必须暂存特定文件，避免误提交临时文件和构建产物。
- 在 `main` 分支直接提交——必须走特性分支 + PR + Squash Merge。
- 用 `127.0.0.1` 做浏览器测试——本机代理可能拦截，使用 `localhost`。
- 碰付费/DRM 加密内容——检测到即拒绝下载并提示用户。


## Go deeper

| Task | Start here |
|---|---|
| 统一语言（业务术语，先查再写码） | [ubiquitous-language.md](docs/domain/ubiquitous-language.md) |
| 需求与验收场景（FR-*） | [feature-spec/](docs/product/feature-spec/README.md) |
| 任务/调度/增量规则（TSK-*） | [task-model.md](docs/domain/task-model.md) |
| 库与账号不变式（INV-*/ACC-*） | [library-and-account-model.md](docs/domain/library-and-account-model.md) |
| 交互旅程与错误 UX（J*） | [interaction/](docs/interaction/README.md) |
| 当前阶段交付包（自包含任务） | [phases/](docs/phases/README.md) |
| Agent 自主交付流程 | [agent-delivery-workflow.md](docs/how-to-guides/developer/agent-delivery-workflow.md) |
| 架构总览 | [architecture.md](docs/explanation/architecture.md) |
| 技术选型决策 | [tech-stack-decision.md](docs/explanation/tech-stack-decision.md) |
| 签名引擎设计 | [sign-engine-design.md](docs/explanation/sign-engine-design.md) |
| 数据模型与存储 | [data-model.md](docs/explanation/data-model.md) |
| 设计系统与 UI 原则 | [design-principles.md](docs/explanation/design-principles.md) |
| 日志规范 | [logging-standards.md](docs/explanation/logging-standards.md) |
| 版本管理与发布流程 | [release-process.md](docs/explanation/release-process.md) |
| 缺陷审查方法论 | [audit-methodology.md](docs/explanation/audit-methodology.md) |
| 贡献规范（人类） | [CONTRIBUTING.md](CONTRIBUTING.md) → [contributing.zh-CN.md](docs/contributing/contributing.zh-CN.md) |
| 文档结构说明 | [docs/README.md](docs/README.md) |
| 立项期决策归档 | [decisions/README.md](docs/archive/decisions/README.md) |
