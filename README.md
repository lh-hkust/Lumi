# 拾光 / LumiCatch

**轻盈拾取，流光归仓 — Catch the light, keep the moments.**

桌面端多媒体作品下载与管理工具。从抖音、TikTok、视频号等平台下载短视频、长视频、图片作品，支持单作品下载、账号全量下载、定时增量归档、多账号管理。

| 你是谁 | 你会得到什么 |
|---|---|
| **普通用户** | 粘贴链接即下载，系统托盘静默运行，不干扰前台工作 |
| **内容收藏者** | 按账号批量下载、点赞/收藏列表下载、定时增量自动归档 |
| **内容创作者** | 全量备份自己的作品，定时增量持续追踪新作品 |

## 核心特性

- **极低资源消耗**：纯 Rust 单进程，内存 <80MB，安装包 <15MB
- **极致流畅**：后台任务不阻塞 UI，异步全链路
- **多平台**：抖音、TikTok、视频号、快手、小红书（插件化扩展）
- **多账号**：同平台多账号 Cookie 隔离，登录态自动维护
- **定时增量**：固定频率 + 闲时自动调度，增量下载新作品
- **本地管理**：SQLite + Manifest + 文件系统三层管理，卸载重装可导入恢复

## 三条上手路径

**用户** —— 装好就用
1. 下载安装包 → 粘贴链接 → 下载
2. 快速上手指南（待编写）

**开发者** —— 改代码、加平台插件
1. 环境搭建（待编写）
2. [架构总览](docs/explanation/architecture.md)
3. [贡献规范](docs/contributing/contributing.zh-CN.md)

**贡献者** —— 报告问题、提交功能
1. [贡献指南](CONTRIBUTING.md)
2. [开发与交付规范](docs/contributing/contributing.zh-CN.md)

## 三分钟跑起来

```bash
pnpm install                             # 安装前端依赖
./scripts/dev.sh                         # 开发模式启动
```

## 技术栈

| 层 | 技术 |
|---|---|
| 桌面框架 | Tauri v2 |
| 后端 | Rust + tokio |
| 前端 | React 19 + TypeScript + shadcn/ui + TailwindCSS |
| 数据库 | SQLite (rusqlite) |
| HTTP | reqwest (async) |
| 签名引擎 | Rust 原生（参考 jiji262/douyin-downloader, MIT） |

## 文档

文档按 [Diátaxis](https://diataxis.fr/) 四象限组织，入口见 [docs/README.md](docs/README.md)。

## 贡献

提交前跑 `./scripts/check.sh`；commit 用 Conventional Commits（见 [贡献规范](docs/contributing/contributing.zh-CN.md)）。

## 许可

MIT。

---

*拾取流光，归仓珍藏。*
