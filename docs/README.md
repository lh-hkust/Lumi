# LumiCatch 文档

> 拾光（LumiCatch）——桌面端多媒体作品下载与管理工具

本文档站按 [Diátaxis](https://diataxis.fr/) 四象限组织。请先确认你的身份，再选择入口。

## 我是用户（用拾光下载和管理作品）

| 我想…… | 去哪里 |
|---------|--------|
| 快速上手：粘贴链接下载第一个作品 | 教程：快速上手（待编写） |
| 批量下载某个账号的所有作品 | 操作指南：账号全量下载（待编写） |
| 设置定时增量自动下载 | 操作指南：定时增量下载（待编写） |
| 管理多个账号 | 操作指南：多账号管理（待编写） |
| 卸载重装后恢复数据 | 操作指南：数据导入恢复（待编写） |
| 理解文件目录组织方式 | [原理：数据模型与存储](explanation/data-model.md) |

## 我是开发者（改代码、加平台插件、扩展引擎）

| 我想…… | 去哪里 |
|---------|--------|
| 装好开发环境并跑通 | 教程：开发者环境搭建（待编写） |
| 理解整体架构 | [原理：架构总览](explanation/architecture.md) |
| 理解技术选型决策 | [原理：技术选型决策](explanation/tech-stack-decision.md) |
| 理解版本管理与自主发布流程 | [原理：版本管理与发布流程](explanation/release-process.md) |
| 理解依赖治理（三源检测与 R1–R4 分级） | [原理：依赖治理](explanation/dependency-governance.md) |
| 理解签名引擎设计 | [原理：签名引擎设计](explanation/sign-engine-design.md) |
| 理解抖音 API Rust 移植与限流根因 | [原理：抖音 API Rust 移植与限流根因](explanation/douyin-api-rust-port.md) |
| 理解视频号解密链路设计 | [原理：视频号解密链路设计](explanation/channels-decryption-design.md) |
| 理解激活码设计 | [原理：激活码设计](explanation/activation.md) |
| 理解数据模型与三层存储 | [原理：数据模型与存储](explanation/data-model.md) |
| 理解设计系统与 UI 原则 | [原理：设计系统与 UI 原则](explanation/design-principles.md) |
| 理解设计语言与主题/图标/多端决策（M6 视觉复兴） | [原理：拾光设计语言 · 为什么这样设计](explanation/design-language.md) |
| 理解缺陷审查方法论 | [原理：缺陷审查方法论](explanation/audit-methodology.md) |
| 新增一条系统通知 | [原理：系统通知设计](explanation/notifications.md) |
| 新增一个平台插件 | 操作指南：新增平台插件（待编写） |
| 查 IPC 命令接口 | 参考：IPC 命令（待编写） |
| 查签名配置 | 参考：签名配置（待编写） |
| 参与贡献 | [贡献指南](contributing/contributing.zh-CN.md) |

## 文档地图

```
docs/
├── tutorials/            学习：手把手带你完成第一个任务
├── how-to-guides/        任务：解决具体问题
│   └── developer/       开发者操作指南
├── reference/            信息：精确查阅的规格与契约
├── explanation/          理解：为什么这样设计
├── contributing/         贡献规范
└── archive/              立项期决策归档
    └── decisions/       决策索引
```

四个象限的分工：

| 象限 | 回答的问题 | 读者状态 |
|------|-----------|---------|
| Tutorials | "带我第一次做成" | 学习中的新手 |
| How-to Guides | "我要完成 X，怎么做" | 已有基础、有明确目标 |
| Reference | "这个字段/参数/命令是什么" | 需要精确信息 |
| Explanation | "为什么是这样" | 需要建立全局理解 |

## 文档事实基线

- 签名算法参考 jiji262/douyin-downloader (MIT) 的 Python 实现，用 Rust 原生重写。
- 签名盐值从 `sign_config.toml` 加载，换盐改配置即可，无需重新编译。
- 立项期的调研、选型、命名对比等一次性材料不进 `docs/`，归档到外部知识库。
- [决策归档](archive/decisions/README.md) 记录立项期决策索引与结论去向。
