# 库与账号模型（聚合、不变式与登录态）

> 收藏库与身份账号是另外两个核心聚合。本文定义它们的不变式、三层存储一致性规则与登录态流转。

## 1. 收藏库（Library）

### 1.1 聚合结构

```
Library（根，库级配置与操作入口）
 ├── LibraryEntry*（聚合根：一个作品的登记）
 │    ├── 标识：(platform, work_id)
 │    ├── 元数据：作者引用、描述、发布时间、类型、原始 JSON
 │    ├── 文件清单：file_path[] + size + 校验和
 │    └── 登记来源：account_id / ListMode / run_id（审计）
 └── IncrementalCursor*（按任务持有，见任务模型）
```

### 1.2 不变式（Invariants）

| ID | 不变式 | 违反后果 |
|----|--------|---------|
| **INV-LIB-01** | `(platform, work_id)` 在库内唯一——判重的唯一权威依据 | 重复登记 |
| **INV-LIB-02** | 库条目记录的文件路径必须位于当前 `library_root` 之内（导入外部库产生的条目标记 `external: true` 例外） | 路径漂移，用户找不到文件 |
| **INV-LIB-03** | Manifest 是 append-only：只追加、不修改、不删除历史行 | 可移植性破坏 |
| **INV-LIB-04** | 导入（从 Manifest 恢复）幂等：同一行重复导入不产生重复条目 | 重装后库膨胀 |
| **INV-LIB-05** | 文件写盘顺序：先写临时文件（同目录 `.part` 后缀）→ 校验 → 原子重命名 → 登记入库 → 追加 Manifest。任何时刻崩溃，不留半登记状态 | 库与磁盘不一致 |

### 1.3 三层一致性模型

```
磁盘文件（真值：字节）  ←─登记─  SQLite（真值：索引）  ←─投影─  Manifest（快照：可移植）
```

- **SQLite 是索引真值**，磁盘是内容真值；Manifest 是前两者的可移植投影（非真值）。
- 一致性方向：以 SQLite ↔ 磁盘对账为准，Manifest 只做单向投影。损坏的 Manifest 可由 SQLite + 磁盘重建。
- **对账操作**（`library verify`）：扫描库条目 → 核对文件存在性与大小 → 标记 `missing`（有记录无文件）/ `orphan`（有文件无记录）。UI 展示对账结果并提供处置动作。

### 1.4 目录与命名（组织规则）

```
{library_root}/
├── manifest.jsonl
└── {平台名}/                          ← 平台层（不可配置）
    └── {作者目录名}/                   ← 作者层（nickname | sec_uid | nickname_sec_uid）
        ├── post/ | like/ | collect/    ← 模式层（group_by_mode 开关，默认开）
        └── {date}_{title}_{work_id}/   ← 作品层（命名模板）
            ├── {…}.mp4
            ├── {…}_cover.jpg
            ├── {…}_music.mp3
            └── {…}_data.json
```

| 规则 | 内容 |
|------|------|
| **LIB-DIR-01** | 命名模板变量白名单：`{id} {title} {author} {author_id} {date} {year} {month} {day} {type} {mode}`；默认 `{date}_{title}_{id}` |
| **LIB-DIR-02** | 非法字符清洗（Windows 保留名/控制字符/`<>:"/\|?*`→`_`）；长度截断时**优先保留 work_id** 尾部（保证可反查） |
| **LIB-DIR-03** | 路径确定性：同一作品 + 同一配置 → 同一路径。这使得"判重 + 补下"天然幂等（覆盖写 `.part` 后原子替换） |

## 2. 身份账号（Identity）

### 2.1 聚合结构

```
Account（聚合根）
 ├── 标识：account_id (UUID)
 ├── 平台 + 用户自定义标签（"个人号"/"工作号"）
 ├── Session（值对象：加密 Cookie 集 + 有效性状态）
 └── 审计：created_at / last_validated_at / last_used_at
```

### 2.2 登录态状态机

```
[添加账号]        [登录成功/验证通过]
   ┌──────────┐        ┌─────────┐
   │ logging_in│──────▶│  active │◀────────┐
   └────┬─────┘        └────┬────┘         │[验证恢复]
        │[用户放弃]         │[验证失败/平台踢下线]│
   ┌────▼─────┐      ┌────▼─────┐          │
   │  aborted │      │  expired │──────────┘
   └──────────┘      └──────────┘
                         ▲   │
              [关键Cookie字段校验]│[检测到失效]
                         └───┘（expired 期间任务失败原因 = 登录失效，不静默重试）
```

| 规则 | 内容 |
|------|------|
| **INV-ACC-01** | Session 的 Cookie 密文仅在内存解密使用；SQLite 存密文；日志中出现即缺陷（`redact` 过滤兜底） |
| **INV-ACC-02** | 同一平台允许多账号并存，Session 互不共享；每条账号记录独立加密（密钥派生自 OS 凭据库，见 [架构总览](../explanation/architecture.md)） |
| **ACC-01 有效性检测** | 主动检测：任务使用前 + 每日定时巡检；检测 = 请求平台轻量接口并校验关键 Cookie 字段（如 ttwid / passport 态） |
| **ACC-02 失效通知** | `expired` 状态变更立即发 UI 事件（非弹窗打断），任务中心与账号页同时可见；使用该账号的作业以"登录失效"失败，**不静默重试**（避免触发风控） |
| **ACC-03 软刷新** | 短时效 Token（如 msToken）过期由适配器静默刷新，不改变 `active` 状态，不需要用户感知 |

### 2.3 登录方式（录入 Session 的途径）

| 方式 | 机制 | 优先级 |
|------|------|--------|
| WebView 登录 | Tauri WebView 打开平台登录页，用户登录后读取 Cookie 直接入库 | 首选（P0） |
| 手动粘贴 | 粘贴浏览器 F12 复制的 Cookie 请求头，解析后入库 | P1 |
| cookies.txt | Netscape 格式文件导入 | P2 |

## 3. 领域事件（跨上下文通知）

| 事件 | 载荷 | 订阅方 |
|------|------|--------|
| `run_progress` | run_id, item 计数, 当前阶段 | Shell（任务中心进度） |
| `run_finished` | run_id, 终态, 统计 | Shell（通知/托盘角标）、Scheduling（游标推进已含） |
| `session_expired` | account_id, platform | Shell（账号页提醒） |
| `library_entry_created` | platform, work_id, 路径 | Shell（收藏库刷新） |
| `platform_circuit_open` | platform, 原因 | Shell（状态提示） |

> 事件用于通知，不用于承载业务决策——决策（判重、互斥、游标）都在发出方闭环。

## 4. 测试要点

- INV-LIB-03/04/05：Manifest 追加与导入幂等，崩溃注入（写一半断电模拟）不留半登记。
- INV-LIB-01：并发注册同一作品（两 Run 同目标）断言只登记一次。
- INV-ACC-01：全量日志扫描断言无 Cookie 明文（模式匹配）。
- ACC-02：mock 平台返回"登录失效"，断言作业失败原因为登录失效且无重试。
