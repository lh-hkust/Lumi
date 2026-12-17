# 原理与决策 (Explanation)

> 面向**理解**——阐释背景、权衡取舍，帮助读者建立全局认知。

## 目录

### 架构与设计

| 文档 | 回答的问题 |
|------|-----------|
| [架构总览](architecture.md) | 系统分几层、为什么是纯 Rust 单进程 |
| [技术选型决策](tech-stack-decision.md) | 为什么选 Tauri v2 + 纯 Rust 而非 GPUI/Electron/Python sidecar |
| [签名引擎设计](sign-engine-design.md) | 签名算法为什么用 Rust 重写、盐值为什么外部化 |
| [视频号解密链路设计](channels-decryption-design.md) | 视频号的媒体地址从哪来、加密前缀怎么还原、为什么不用代理和第三方 API |
| [数据模型与存储](data-model.md) | 为什么是 SQLite + Manifest + 文件系统三层 |
| [设计系统与 UI 原则](design-principles.md) | 设计令牌层为什么这样分、视觉验证为什么必须 |

### 工程规范

| 文档 | 回答的问题 |
|------|-----------|
| [日志规范](logging-standards.md) | 日志怎么分级、span 怎么标、敏感信息怎么脱敏 |
| [版本管理与发布流程](release-process.md) | 版本号怎么同步、发布前检查什么、制品怎么命名 |
| [依赖治理](dependency-governance.md) | 依赖怎么检测（三源+漏洞）、最小必要依赖、升级怎么分级决策（R1–R4）、豁免怎么登记 |
| [缺陷审查方法论](audit-methodology.md) | 审查维度怎么分、P0-P3 怎么定级、视觉验证为什么必须有 |

## 立项期材料

立项期调研、选型、命名对比文档已移出仓库，原文在外部知识库。
索引与结论去向见 [决策归档](../archive/decisions/README.md)。
