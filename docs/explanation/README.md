# 原理与决策 (Explanation)

> Diátaxis 定义：面向**理解**——阐释背景、权衡取舍，帮助读者建立全局认知。
> 这里不写操作步骤（去 [How-to](../how-to-guides/README.md)），也不写字段表（去 [Reference](../reference/README.md)）。

## 目录

### 架构与设计

| 文档 | 回答的问题 | 受众 |
|------|-----------|------|
| [架构总览](architecture.md) | 系统分几层、为什么是纯 Rust 单进程 | 开发者 |
| [技术选型决策](tech-stack-decision.md) | 为什么选 Tauri v2 + 纯 Rust 而非 GPUI/Electron/Python sidecar | 开发者、决策者 |
| [签名引擎设计](sign-engine-design.md) | 签名算法为什么用 Rust 重写、盐值为什么外部化 | 开发者 |
| [数据模型与存储](data-model.md) | 为什么是 SQLite + Manifest + 文件系统三层 | 开发者 |
| [设计系统与 UI 原则](design-principles.md) | 设计令牌层为什么这样分、视觉验证为什么必须 | 开发者、UI 贡献者 |

### 方法论

| 文档 | 回答的问题 | 受众 |
|------|-----------|------|
| [缺陷审查方法论](audit-methodology.md) | 审查维度怎么分、P0-P3 怎么定级、视觉验证为什么必须有 | 开发者、审查者 |

### 立项期材料

立项期调研、选型、命名对比文档已移出仓库，原文在外部知识库。
索引与结论去向见 [决策归档](../archive/decisions/README.md)。
