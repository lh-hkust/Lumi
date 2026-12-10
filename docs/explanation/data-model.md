# 数据模型与存储

**三层存储：SQLite（结构化）+ Manifest JSONL（可移植）+ 文件系统（可浏览），各有职责，互不替代。**

## 为什么三层

| 层 | 技术 | 职责 | 不可替代的原因 |
|----|------|------|--------------|
| SQLite | rusqlite | 元数据、去重、账号、定时任务、关联查询 | 结构化查询、去重效率、事务一致性 |
| Manifest JSONL | append-only | 下载清单、跨工具兼容、导入恢复 | 人类可读、可移植、不依赖数据库 |
| 文件系统 | 目录树 | 媒体文件、封面、元数据 | 直观可浏览、可手动管理、不依赖程序 |

任何一层缺失都会丢失能力：无 SQLite 无法高效去重；无 Manifest 卸载重装无法恢复；无文件系统用户无法直接浏览。

## 文件系统目录结构

```
下载根目录/
├── manifest.jsonl
├── 抖音/
│   ├── 作者昵称_sec_uid/
│   │   ├── post/
│   │   │   └── 2024-02-07_作品标题_aweme_id/
│   │   │       ├── *.mp4 / *.jpg
│   │   │       ├── *_cover.jpg
│   │   │       ├── *_data.json
│   │   │       └── *_music.mp3
│   │   └── like/
│   └── 另一作者/
└── TikTok/
    └── ...
```

### 命名模板系统

- 变量白名单：`{id}` `{title}` `{author}` `{date}` `{type}` `{mode}` 等
- 默认模板：`{date}_{title}_{id}`
- 日期优先使用作品发布时间 `create_time`
- 非法字符清洗（跨平台兼容）
- 长度截断优先保留作品 ID

## 增量判重机制（T 2.5 落地）

增量是默认（AGENTS.md）。游标按目标种类区分依据（任务模型 §5），**不能一刀切用 publish_time**：

| 目标种类 | 游标策略 |
|---------|---------|
| `author_posts`（含合集/音乐页变体） | **水位线**：该任务在库内确认过的作品（登记成功与判重跳过 alike——"已下载作品"）的 max publish_time（取列表口径的时间戳）。重跑只拉更新——遇到严格更旧的作品即停止翻页；处于水位线上的作品（时间并列）与无时间戳作品保守放行 |
| `author_likes` / `my_likes` / `author_collections` / `my_collections` | **早停**：翻页直到**连续 20 条**判重后跳过即停；混排列表（新旧交替）打断连续窗口即继续翻页 |
| `single_work` | 无游标（单次操作，沿用 M1 登记幂等） |

双重判重（TSK-14，判重前移到发现期 fetch 边界）：

```
1. 发现作品 → 建 run_item（fetching_meta）
2. 库查询 (platform, work_id)：SQLite library_entry 表
3. 磁盘校验：该条目记录的全部文件存在于库根下
4. 两者均存在 → Item 走 skipped（fetching_meta→skipped 主路径，无元数据拉取、无媒体下载）
5. 库有记录但文件缺失 → 按 redownload_missing 配置分叉：
   true → 重新下载并原子替换同路径（LIB-DIR-03 路径确定性保证幂等）
   false → skipped（缺文件对账与补下是 FR-LB-08 的显式动作）
```

游标推进（TSK-15）：水位线只在 **Run 终态**（判定的 succeeded / partial / failed——与 Run 成败无关，库内确认过的作品水位可推进；失败/被拒 Item 不计入确认集，其恢复走原 Run 内重试）由执行器自身在 settle 尾部持久化；Run 级阻断（限流预算耗尽、登录失效等中途断流）、用户取消、进程崩溃都不推进——宁可下次多查几页，不可漏作品；T 2.4 启动清扫不触碰游标。全量任务重跑自动增量（TSK-16）：游标按任务持有，同一 task 的每次执行自动带上游标，无需新建任务。

`redownload_missing` 持久化为全局设置 `download.redownload_missing`（`settings` 表，默认 `false`——未在规格中钉死，按"任务的本职是拉新作、缺文件补下是对账（FR-LB-08）的显式动作"保守取默认；运行时逐次读取而非任务快照，使 FR-LB-07-H1 的"补下行为随配置切换"对既有任务生效）。IPC 命令面：`get_setting_bool` / `set_setting_bool`。

单靠 SQLite 会在数据库损坏时漏判；单靠文件系统会在文件被手动删除时误判。双重判重互为兜底。

## 整理索引（标签与分组）

收藏库的整理维度是**纯 SQLite 逻辑视图**（迁移 `009_library_organize`；领域模型 §1.5）：标签与分组只存在于索引里，与磁盘目录彻底解耦——打标签、入分组、重命名、删除都**不移动任何文件、不写 Manifest、不需要对账**（INV-LIB-06 / INV-LIB-07）。目录结构仍然只由命名模板规则（LIB-DIR-01..03）决定。

| 表 | 职责 | 关键约束 |
|----|------|---------|
| `tag` | 标签名 | `name` 唯一（逐字节比较，区分大小写） |
| `tag_entry` | 标签 ↔ 条目（多对多） | 主键 `(tag_id, platform, work_id)` |
| `"group"` | 分组名 | `name` 唯一；`group` 是 SQL 关键字，语句中一律加引号 |
| `group_entry` | 分组 ↔ 条目（多对多；一个条目可属多个分组） | 主键 `(group_id, platform, work_id)` |

- **条目以 INV-LIB-01 身份 `(platform, work_id)` 被引用**，不使用 `library_entry.rowid`（主键不是 rowid 别名的表，其 rowid 在 VACUUM 后并不稳定）。
- **名称规则**：去除首尾空白后非空、最多 64 个字符、不含控制字符、同一种类内唯一；不满足时以稳定错误码拒绝（`name_empty` / `name_taken` / `name_too_long` / `name_invalid`）。
- **陈旧选择**：对已不在库中的条目打标签 / 入分组，整次调用被拒绝（`entry_not_found`），不做部分应用。
- **删除分组或标签只删除关联行**：成员条目与文件原样保留（FR-LB-11-A1）。标签失去最后一个条目后自动消失；分组允许为空。
- **读取一律联接 `library_entry`**：条目已不存在的历史关联行不会出现在清单、计数或筛选结果里。
- **浏览查询的两个新维度**：`query_library` 在平台 / 作者 / 模式 / 类型 / 关键词之上，再以 AND 叠加「标签」（按标签名匹配；多个标签可取并集或交集）与「分组」（按分组 id）两个子句。因为按名字匹配，重命名标签后旧名自然失效、新名命中全部条目（FR-LB-10-A2）。

## Manifest JSONL 格式

```json
{
    "date": "2024-02-07",
    "platform": "douyin",
    "work_id": "7331203341890049058",
    "author_name": "创作者昵称",
    "author_id": "MS4wLjAB...",
    "desc": "作品描述",
    "media_type": "video",
    "actual_quality": "1080p",
    "watermarked": false,
    "tags": ["旅行", "风景"],
    "file_names": ["2024-02-07_标题_7331203341890049058.mp4"],
    "file_paths": ["抖音/作者/post/2024-02-07_标题_7331203341890049058/"],
    "publish_timestamp": 1707292800,
    "recorded_at": "2026-12-02T10:00:00Z"
}
```

> 键名历史：示例键 `aweme_id` 自 T 1.8 起统一为 `work_id`（统一语言 #1 的
> 表名/文档用语迁移；T 1.7 实现即已映射，示例此前保留了旧拼写）。
> `actual_quality`（实际档位，FR-DL-09-A2）与 `watermarked`（水印标记，
> FR-DL-10-A2）为 T 1.8 新增的可选键：新登记写入；缺省键（迁移前的旧行）
> 仍可解析读取。
>
> 示例中的 `tags` 是早期预留的键，**实现里始终写入空数组**：标签与分组是纯索引
> 维度，永不投影进 Manifest（INV-LIB-06；见上文「整理索引」）。

JSONL 而非 JSON 数组：append-only（不需要解析整个文件就能追加），损坏只影响最后一行，可增量导入。

## 数据导入恢复

卸载/重装后通过 Manifest 恢复：
1. 扫描指定目录下的 `manifest.jsonl`
2. 逐行解析并写入 SQLite
3. 匹配文件系统中实际文件
4. 支持增量导入（只导入新增行）
5. 重复导入不产生重复记录

详细字段参考见 [参考目录](../reference/README.md)（待编写）。
