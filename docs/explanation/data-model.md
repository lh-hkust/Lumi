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

## 增量判重机制

双重判重：

```
1. 查询 SQLite: 该作者上次下载的最新作品 publish_time
2. 只拉取 publish_time > last_download_time 的新作品
3. 对每个新作品，查 SQLite 确认未已下载（防止时间偏差遗漏）
4. 磁盘文件校验: 文件缺失但 SQLite 有记录 → 根据 redownload_missing 配置决定
```

单靠 SQLite 会在数据库损坏时漏判；单靠文件系统会在文件被手动删除时误判。双重判重互为兜底。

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

JSONL 而非 JSON 数组：append-only（不需要解析整个文件就能追加），损坏只影响最后一行，可增量导入。

## 数据导入恢复

卸载/重装后通过 Manifest 恢复：
1. 扫描指定目录下的 `manifest.jsonl`
2. 逐行解析并写入 SQLite
3. 匹配文件系统中实际文件
4. 支持增量导入（只导入新增行）
5. 重复导入不产生重复记录

详细字段参考见 [参考目录](../reference/README.md)（待编写）。
