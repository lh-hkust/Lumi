# 拾光 / LumiCatch

**轻盈拾取，流光归仓 — Catch the light, keep the moments.**

桌面端社交平台作品收藏器。从抖音、TikTok、视频号等平台采集短视频、长视频、图片作品，支持单作品采集、账号全量采集、定时增量归档、收藏库管理（浏览/搜索/标签/分组）、多账号管理。

| 你是谁 | 你会得到什么 |
|---|---|
| **普通用户** | 粘贴链接即收藏，系统托盘静默运行，不干扰前台工作 |
| **内容收藏者** | 按账号批量下载、点赞/收藏列表下载、定时增量自动归档 |
| **内容创作者** | 全量备份自己的作品，定时增量持续追踪新作品 |

## 核心特性

- **极低资源消耗**：纯 Rust 单进程，内存 <80MB，安装包 <15MB
- **极致流畅**：后台任务不阻塞 UI，异步全链路
- **多平台**：抖音、TikTok、视频号、快手、小红书（插件化扩展）
- **多账号**：同平台多账号 Cookie 隔离，登录态自动维护
- **定时增量**：固定频率 + 闲时自动调度，增量下载新作品
- **本地管理**：SQLite + Manifest + 文件系统三层管理，卸载重装可导入恢复

## 当前状态 / Current Status

**v0.3.0（M2 批量与增量）已交付**：粘贴作者链接 → 选模式（作品/点赞/收藏夹，不可见置灰）→ 创建归档任务——可追踪的批量作业带翻页退避、平台熔断、崩溃恢复与增量判重（重复执行零重复文件）；任务中心呈现进度/重试/取消/限流倒计时；收藏库可浏览、筛选与搜索（1000 条 <100ms）。全部引擎语义离线可测（497 Rust + 107 前端测试）；L5 真实冒烟验证应用侧全链路（平台侧免 Cookie 列表被拒，登录态为下一阶段交付）。变更明细见 [CHANGELOG.md](CHANGELOG.md)。

**v0.3.0 (M2 batch and incremental) delivered**: paste an author link → pick a mode (posts/likes/collections, invisible ones greyed) → create the archive task — tracked batch runs with paged backoff, platform circuit breaking, crash recovery, and incremental dedup (repeated executions leave zero duplicate files); the task center shows progress/retry/cancel/the rate-limit countdown; the library is browsable, filterable, and searchable (1000 entries under 100ms). All engine semantics offline-testable (497 Rust + 107 frontend tests); the L5 real smoke verified the app-side chain end-to-end (the platform refuses cookie-less listings — login state is next phase's deliverable). See [CHANGELOG.md](CHANGELOG.md).

## 三条上手路径

**用户** —— 装好就用
1. 下载安装包 → 粘贴链接 → 收藏第一个作品
2. 快速上手指南（待编写）

**开发者** —— 改代码、加平台插件
1. 环境搭建（待编写）
2. [架构总览](docs/explanation/architecture.md) · [贡献规范](docs/contributing/contributing.zh-CN.md)

**贡献者** —— 报告问题、提交功能
1. [贡献指南](CONTRIBUTING.md)
2. [开发与交付规范](docs/contributing/contributing.zh-CN.md)

## 三分钟跑起来

```bash
pnpm install                             # 安装 UI 层依赖
./scripts/dev.sh                         # 开发模式启动
```

Windows 原生 PowerShell（无 Git Bash）时用同名 `.ps1`：

```powershell
npx -y pnpm@10.28.2 install              # 安装 UI 层依赖（pnpm 11 + Node 25 有 fetch 缺陷时用此回退）
./scripts/dev.ps1                        # 开发模式启动
```

## 技术栈

| 层 | 技术 |
|---|---|
| 桌面框架 | Tauri v2 |
| 核心引擎 | Rust + tokio |
| UI 层 | React 19 + TypeScript + shadcn/ui + TailwindCSS |
| 数据库 | SQLite (rusqlite) |
| HTTP | reqwest (async) |
| 签名引擎 | Rust 原生（参考 jiji262/douyin-downloader, MIT） |

## 文档

文档按 [Diátaxis](https://diataxis.fr/) 四象限组织（教程/指南/参考/原理），入口见 [docs/README.md](docs/README.md)。

## 贡献

提交前跑 `./scripts/check.sh`；commit 用 Conventional Commits（见 [贡献规范](docs/contributing/contributing.zh-CN.md)）。

## 许可

MIT。

---

*拾取流光，归仓珍藏。*
