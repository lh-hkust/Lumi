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

**v0.5.0（M3 账号与调度）已交付**：多账号加密登录态（粘贴 Cookie / WebView 登录 / 失效巡检与重登恢复）；调度器（间隔/闲时/错过补跑/触发合并，全部模拟时钟验证）；绑定账号的"我的"点赞/收藏夹下载与关注列表批量追踪；定时计划页（J5）；清单导入恢复与库对账（J6）。670 Rust + 205 前端测试；Cookie 全程密文存储、日志零明文（安全抽查实证）。真实平台登录链路验证入口就绪（见 L5 记录）。变更明细见 [CHANGELOG.md](CHANGELOG.md)。

**v0.5.0 (M3 accounts and scheduling) delivered**: multi-account encrypted login states (paste-Cookie / WebView login / expiry patrols with re-login recovery); the scheduler (interval / idle / missed catch-up / coalescing, all verified on a paused clock); the account-bound my-likes/my-collections downloads and the following-list bulk tracking; the schedules page (J5); the manifest restore and library verification (J6). 670 Rust + 205 frontend tests; cookies ciphertext at rest and absent from logs (verified by direct spot-checks). The real-platform login smoke entries are live (see the L5 record). See [CHANGELOG.md](CHANGELOG.md).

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
