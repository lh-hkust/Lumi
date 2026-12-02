# 上下文映射（Bounded Contexts）

> 单进程不等于单一边界。Rust workspace 内用模块边界实现限界上下文，
> 每个上下文有独立的数据所有权与明确的对外契约。
>
> **定位视角**：产品是"社交平台作品收藏器"——**收藏库（Library）是价值核心**，采集引擎是给库供货的服务，其余上下文都是支撑。读下图时先看 Library，再看谁为它供给。

## 六个限界上下文

```
┌─────────────────────────────────────────────────────────────┐
│                     应用壳 Shell                              │
│   UI(React) │ 设置 │ 托盘 │ i18n │ 更新 │ 激活码 │ 通知        │
└───────┬─────────────────────────────────────────────────────┘
        │ Tauri IPC（命令 + 事件）
        ▼
┌──────────────┐   触发    ┌──────────────────┐
│   调度        │ ────────▶ │    采集引擎        │
│  Scheduling   │           │  Acquisition      │
└──────────────┘           │  (任务/作业/并发/   │
                           │   退避/增量游标)    │
                           └───┬──────────┬────┘
                     签名请求  │          │ 写入作品与文件
                    (经适配器) │          ▼
        ┌─────────────────────┘   ┌──────────────┐
        ▼                         │   收藏库       │
┌──────────────┐    Cookie 供给    │  Library      │
│  平台适配      │ ◀─────────────  │ (条目/清单/    │
│ Platform      │                 │  判重/导入)     │
│ Adapter       │                 └──────────────┘
│ (抖音/TikTok/  │   Cookie 存取   ┌──────────────┐
│  视频号/…)     │ ◀─────────────  │  身份账号       │
└──────────────┘                 │  Identity      │
                                 │ (账号/登录态)    │
                                 └──────────────┘
```

## 各上下文的职责与所有权

| 上下文 | 负责 | 不负责 | 数据所有权 |
|--------|------|--------|-----------|
| **应用壳 Shell** | 窗口/托盘/设置/语言/更新/激活/通知；把用户操作转成命令、把引擎事件转成 UI 状态 | 任何业务规则 | 设置项、激活状态 |
| **调度 Scheduling** | 触发时机计算（间隔/闲时/补跑）、任务级互斥、错过合并 | 如何下载、下载什么 | 任务表、调度计划 |
| **采集引擎 Acquisition** | 作业编排：翻页采集→逐项调度→统计汇总；全局并发闸门；退避与限流；增量游标推进 | 平台 API 细节；文件归属 | 作业表、下载项表 |
| **平台适配 PlatformAdapter** | URL 解析、API 客户端、签名、平台错误标准化、元数据归一化 | 存储、任务、调度 | 无独立存储（无状态，签名参数读配置） |
| **收藏库 Library（产品核心）** | 库条目登记、三层一致性、判重查询、文件命名与落盘、Manifest、导入恢复；**整理**（标签/分组，纯索引）与检索（浏览/搜索） | 从平台获取数据 | 作品表、标签/分组表、清单文件、下载根目录 |
| **身份账号 Identity** | 账号 CRUD、登录态加密存取、有效性检测、失效提醒 | 用 Cookie 做业务请求 | 账号表（加密 Cookie） |

## 上下文间映射模式

| 关系 | 模式 | 契约 |
|------|------|------|
| Shell → 其余各上下文 | 开放主机服务（IPC 命令层） | `src-tauri/src/ui/` 命令只做转发与 DTO 组装，不含业务规则 |
| Scheduling → Acquisition | 客户/供方 | 触发接口：`spawn_run(task) -> RunId`；调度不知道作业内部 |
| Acquisition → PlatformAdapter | 防腐层（ACL） | 适配器返回**平台无关**的 `WorkMeta`/`PageBatch`/`AdapterError`；平台错误码在此翻译成标准错误枚举 |
| Acquisition → Library | 客户/供方 | `register_work(meta, files) -> RegisterOutcome{Created\|Skipped\|Conflict}`；判重在库内闭环 |
| PlatformAdapter → Identity | 供方 | `provide_session(platform, account_id) -> Session`；适配器不持有 Cookie 存储权 |
| Acquisition → Identity | 事件订阅 | 登录态失效事件 `session_expired` → 作业标记失败原因并通知 Shell |

## 新平台接入轨（扩展性承诺）

接入一个新平台**只允许改动一个上下文**：

1. 新建 `platform/<name>/` 适配器模块：URL 解析 + API 客户端 + 元数据归一化（+签名，如需）。
2. 在适配器注册表中登记（注册表是唯一需要触碰的既有文件）。
3. 通过适配器契约测试套件（固定输入→标准输出）。
4. 调度、采集、收藏库、账号、UI **零改动**——平台能力差异通过适配器的能力声明（capability flags：`supports_likes`/`supports_collections`/`requires_login_for`…）暴露，UI 据此裁剪选项。

> 这条轨是"平台插件是唯一扩展点"的可验证表述：接入新平台若需要改核心四上下文，视为架构违规。

## 与代码结构的对应

| 上下文 | 模块根 |
|--------|--------|
| Shell | `src/`（前端）+ `src-tauri/src/ui/` + `src-tauri/src/app/` |
| Scheduling | `src-tauri/src/core/scheduler/` |
| Acquisition | `src-tauri/src/core/acquisition/` |
| PlatformAdapter | `src-tauri/src/platform/`（trait 定义于 `platform/mod.rs`） |
| Library | `src-tauri/src/storage/` + `src-tauri/src/library/` |
| Identity | `src-tauri/src/account/` |

详见 [架构总览](../explanation/architecture.md)。
