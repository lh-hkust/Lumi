# 技术选型决策

## 决策结论

**Tauri v2 + 纯 Rust 单进程架构。**

| 维度 | 选定方案 |
|------|---------|
| 桌面框架 | Tauri v2 |
| 后端语言 | Rust（纯 Rust，无 Python sidecar） |
| 前端框架 | React 19 + TypeScript |
| UI 组件库 | shadcn/ui + TailwindCSS |
| 数据库 | SQLite (rusqlite) |
| 签名引擎 | Rust 原生（参考 jiji262/douyin-downloader, MIT） |
| Cookie 获取 | Tauri WebView（替代 Playwright） |

## 为什么选 Tauri v2

Tauri v2 是唯一在四项硬需求上全部内置解决的框架：

| 硬需求 | Tauri v2 | GPUI | Slint | egui |
|--------|:---:|:---:|:---:|:---:|
| 系统托盘 | ✅ 内置插件 | ❌ | ❌ | ⚠️ 外部 |
| 安装器打包 | ✅ 完善 | ❌ | ❌ | ❌ |
| 多语言 i18n | ✅ Web 生态 | ❌ | ✅ 内置 | ❌ |
| 自动更新 | ✅ 内置 | ❌ | ❌ | ❌ |

资源消耗对比：

| 指标 | Electron | Tauri v2 | GPUI |
|------|:---:|:---:|:---:|
| 安装包 | ~147MB | **3-10MB** | ~96MB |
| 运行内存 | 200-400MB | **50-100MB** | ~440MB* |

> *GPUI 的 440MB 是 Cap 录屏场景实测（含视频解码），非下载器场景。

### 为什么不选 GPUI

1. GPUI 缺少系统托盘、安装器、多语言三项硬需求的内置支持
2. GPUI 的性能优势在下载器场景不明显——下载器无视频解码负载
3. Tauri v2 的内存(50-100MB)和安装包(3-10MB)反而优于 GPUI(440MB/96MB)
4. Tauri v2 可未来渐进式迁移到 GPUI——Cap 已证明 Tauri→GPUI 迁移路径可行

## 为什么纯 Rust 而非 Rust + Python Sidecar

| 维度 | 混合架构（Rust + Python） | 纯 Rust 单进程（选定） |
|------|--------------------------|---------------------|
| 架构复杂度 | 三层（Tauri + Rust + Python sidecar） | 两层（Tauri + Rust） |
| 进程间通信 | localhost HTTP + 随机 Token | 不需要 |
| 安装包体积 | ~40MB | ~15MB |
| 运行内存 | 双进程 | 单进程 |
| 打包复杂度 | Tauri bundler + PyInstaller | Tauri bundler 仅 |
| Cookie 获取 | Playwright | Tauri WebView |
| 协议风险 | 极低（MIT 不可撤销） | 零 |

签名算法全部是纯算法代码（MD5/base64/位运算/字符编码表），可移植到 Rust。盐值外部化设计解决了"换盐需重新编译"的问题。

## 仓库策略

**新建仓库，签名算法用 Rust 原生重写。**

| 选项 | 评估 | 结论 |
|------|------|------|
| Fork jiji262/douyin-downloader | Python CLI 代码，需大改；fork 同步负担 | ❌ |
| 新建仓库，pip install douyin-dl-cli | 它是 CLI 工具非库；内部模块非稳定 API | ❌ |
| 新建仓库，vendor Python 签名模块 | 需 Python 运行时；增加架构复杂度 | ❌ |
| **新建仓库，Rust 原生重写签名** | 完全可控；纯 Rust 单进程；盐值外部化 | ✅ |

代码注释中标注参考来源：`// Reference: jiji262/douyin-downloader (MIT License)`
