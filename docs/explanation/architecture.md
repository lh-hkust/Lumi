# 架构总览

**纯 Rust 单进程：Tauri v2 壳 + Rust 核心引擎，无 Python sidecar、无额外端口暴露。**

## 分层设计

```
┌──────────────────────────────────────────────┐
│            Tauri v2 UI 壳                      │
│      React + TailwindCSS + shadcn/ui           │
├──────────────────────────────────────────────┤
│            Tauri IPC 通信层                     │
│       (Rust ↔ Web UI，类型安全命令)             │
├──────────────────────────────────────────────┤
│            Rust 核心引擎 (单进程)                │
│                                              │
│  调度器 │ SQLite │ 文件管理 │ 并发控制(Semaphore) │
│  限速/重试 │ 账号管理 │ 激活码 │ 系统托盘         │
│  签名引擎 │ Cookie 管理 │ 浏览器登录 │ 视频号解密  │
├──────────────────────────────────────────────┤
│            平台插件层 (可扩展)                   │
│  抖音 │ TikTok │ 视频号 │ 快手 │ 小红书          │
├──────────────────────────────────────────────┤
│            本地文件系统                          │
│  SQLite DB │ Manifest JSONL │ 媒体文件          │
└──────────────────────────────────────────────┘
```

## 为什么是单进程

最初考虑过"Tauri v2 + Rust 核心 + Python Sidecar"混合架构，最终选择纯 Rust 单进程。核心原因：架构简化（单进程无需 IPC/端口/Token）、安装包减半（无需 Python 运行时）、打包一步完成、Cookie 获取用 Tauri WebView 零额外依赖。

详细对比和选型推理见 [技术选型决策](tech-stack-decision.md)。

## 核心设计原则

1. **静默优先**：程序默认后台运行（系统托盘），关闭窗口 = 最小化到托盘。仅托盘运行时内存 <80MB、CPU <1%。

2. **平台插件是唯一扩展点**：新平台 = 新 `PlatformAdapter` trait 实现 + URL 解析器 + 签名适配（如需），不改核心下载/存储/队列逻辑（接入轨见 `src-tauri/src/platform/mod.rs` 与契约测试 `src-tauri/tests/platform_contract.rs`）。

3. **签名盐值是配置，不是代码**：`sign_config.toml` 外部化盐值和平台参数，换盐改配置文件无需重新编译。

4. **增量是默认行为**：所有批量下载默认增量（SQLite 判重 + 磁盘文件校验）。

5. **后台任务不阻塞 UI**：所有耗时操作走 tokio 异步，UI 通过 Tauri IPC 获取进度。

6. **网页读取本地文件只经收藏库守卫**：渲染端给出的路径是不可信输入。页面读取库内文件只有两条通路，都以「库根相对路径 + `LibraryStore::open_file_guard`（规范化后必须位于库根内，INV-LIB-02）」为准：缩略图与图集页走 `read_library_file` 命令（整文件读取，有大小上限）；详情面板的视频走自定义 URI scheme `library-media`（只放行视频容器——以实际打开的文件为准，而不是请求字符串；只响应主窗口；按 `Range` 分块响应；同时在读的请求有上限；不加 CORS 头；实现见 `src-tauri/src/ui/library_media.rs`，边界由 `src-tauri/tests/ipc_library_media.rs` 逐条钉住）。不启用 asset 协议（其授权范围是静态配置，而收藏库根目录可移动），也不为省事放宽 CSP 或开放无范围的文件访问。

## 并发控制

使用 tokio `Semaphore` 实现并发控制，支持运行时动态调整：
- `Semaphore::add_permits()` 增加并发上限
- 忘记（forget）permit 减少上限
- 无需自研队列管理器，tokio 原生方案成熟且零额外依赖

## 目录结构

```
src-tauri/
├── src/
│   ├── main.rs               # 入口
│   ├── app/                   # 应用生命周期、配置、单实例
│   ├── core/                  # 核心引擎
│   │   ├── scheduler.rs       # 任务调度器
│   │   ├── rate_limiter.rs     # 限速器
│   │   ├── retry_handler.rs   # 重试处理
│   │   └── incremental.rs     # 增量下载
│   ├── storage/               # 存储层
│   │   ├── database.rs        # SQLite
│   │   ├── manifest.rs        # Manifest JSONL
│   │   └── file_manager.rs    # 文件管理
│   ├── account/               # 账号管理
│   ├── platform/              # 平台插件
│   │   ├── mod.rs             # PlatformAdapter trait + 适配器注册表
│   │   ├── douyin/            # 抖音（含签名引擎）
│   │   │   └── sign/          # Rust 原生签名
│   │   ├── tiktok/
│   │   ├── wechat/
│   │   └── ...
│   ├── ui/                    # Tauri 命令（IPC 接口）
│   └── utils/                 # 工具
├── Cargo.toml
└── tauri.conf.json
```

## 数据流

```
用户粘贴链接
  → URL 解析器识别类型
  → 平台插件获取作品详情（签名引擎签名请求）
  → 文件管理器流式下载（256KB chunk）
  → SQLite 写入元数据 + Manifest JSONL 追加
  → UI 进度更新（Tauri IPC，不阻塞渲染）
```
