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
- **主题化外观**：三套内置主题（暖光/夜航/流式）+ 自定义主题，布局/宽度/密度随主题变

## 当前状态 / Current Status

**v1.4.0（M5 平台扩展）已发布；M6「视觉复兴」已交付合入 main（待发布）**：五平台采集（抖音、TikTok、视频号、快手、小红书，能力声明按平台实况诚实点亮）；M6 将应用重新定位为「回忆管理助手」——三套内置主题暖光/夜航/流式（布局/宽度/密度随主题变）+ system 跟随 + 自定义主题（WCAG AA 对比度 guard），全新「萤光罐」应用图标（替换旧 X mark），Mac 式 inset 浮动内容卡 UI 与情绪化空态；设计决策成文于 [design-language.md](docs/explanation/design-language.md)。1269 前端测试（68 文件，含主题套件 314）+ Rust 测试套件，完整门禁 9/9 绿；Cookie 全程密文存储、日志零明文。变更明细见 [CHANGELOG.md](CHANGELOG.md)。

**v1.4.0 (M5 platform expansion) released; M6 "visual renaissance" delivered and merged into main (pending release)**: five-platform collection (Douyin, TikTok, WeChat Channels, Kuaishou, Xiaohongshu — capability declarations lit honestly per platform); M6 repositions the app as a "memory-management assistant" — three built-in themes warm/night/stream (layout, width and density vary with the theme) + system follow + custom themes (WCAG AA contrast guard), the new "jar of fireflies" app icon (replacing the old X mark), a Mac-style inset floating-card UI and emotional empty states; the design decisions are written down in [design-language.md](docs/explanation/design-language.md). 1269 frontend tests (68 files, incl. the 314-case theme suite) + the Rust test suite, the full 9-step gate chain green; cookies ciphertext at rest and absent from logs. See [CHANGELOG.md](CHANGELOG.md).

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
