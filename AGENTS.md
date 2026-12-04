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
./scripts/check.sh         # 提交前全量检查（clippy + fmt + test + build）
./scripts/dev.sh           # 开发模式启动（tauri dev）
./scripts/build.sh         # 生产构建（NSIS / DMG）
```

> 脚本封装了完整命令链。如需单独执行某一步，脚本内注释了拆分命令。
> Windows 原生 PowerShell 环境用同名 `.ps1`（行为与 `.sh` 一致）；修改检查链时两套入口须同步更新。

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


## Go deeper

| Task | Start here |
|---|---|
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
