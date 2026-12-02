# LumiCatch 文档

> 拾光（LumiCatch）——桌面端社交平台作品收藏器。

本仓库的文档分五层：先定义**做什么**（产品），再定义**业务如何运转**（领域）与**用户如何使用**（交互），然后按**阶段交付**（可交给 Coding Agent 的需求包），最后沉淀**为什么这样设计**（原理）。

## 快速入口（按你的身份）

**产品/设计** —— 理解产品全貌
1. [产品简报](product/product-brief.md) → [功能规格](product/feature-spec/README.md) → [非功能需求](product/non-functional-requirements.md)
2. [核心旅程](interaction/core-journeys.md) → [信息架构](interaction/information-architecture.md)

**架构/开发** —— 理解系统并动手
1. [架构总览](explanation/architecture.md) → [技术选型决策](explanation/tech-stack-decision.md)
2. [统一语言](domain/ubiquitous-language.md) → [上下文映射](domain/context-map.md) → [任务模型](domain/task-model.md)
3. [贡献规范](contributing/contributing.zh-CN.md)

**Coding Agent** —— 自主推进一个阶段的开发
1. [AGENTS.md](../AGENTS.md)（红线）→ [Agent 交付工作流](how-to-guides/developer/agent-delivery-workflow.md)
2. 领取阶段包：[phases/](phases/README.md)（每个文件自包含）
3. 规则细节按引用回读 [domain/](domain/README.md) 与 [product/feature-spec/](product/feature-spec/README.md)

**用户** —— 使用拾光（待产品成型后编写）
- 快速上手 / 账号全量下载 / 定时增量 / 多账号 / 卸载重装恢复 → tutorials/ 与 how-to-guides/

## 文档地图

```
docs/
├── product/                      定义层：做什么
│   ├── product-brief.md            定位/用户/场景/非目标
│   ├── feature-spec/               功能规格 FR-*（含可验证验收场景）
│   ├── non-functional-requirements.md   NFR-* 资源/流畅/可靠/安全/合规
│   └── milestones.md               里程碑 M0–M5 与发布标准
├── domain/                        模型层：业务如何运转
│   ├── ubiquitous-language.md      统一语言（术语唯一权威来源）
│   ├── context-map.md              限界上下文与新平台接入轨
│   ├── task-model.md               任务/作业/调度语义（TSK-* 规则）
│   └── library-and-account-model.md 库/账号聚合与不变式（INV-*）
├── interaction/                   体验层：用户如何使用
│   ├── information-architecture.md 导航与页面职责
│   ├── core-journeys.md            七条核心旅程（J1–J7）
│   ├── feedback-and-progress.md    进度/通知/空态规则
│   └── error-handling.md           错误分类与呈现
├── phases/                        交付层：阶段需求包
│   ├── README.md                   阶段索引与依赖
│   └── phase-0..5                  M0–M5 自包含交付包
├── how-to-guides/                 任务层：解决具体问题
│   └── developer/
│       └── agent-delivery-workflow.md   Agent 自主交付流程
├── explanation/                   原理层：为什么这样设计
│   ├── architecture.md / tech-stack-decision.md / sign-engine-design.md
│   ├── data-model.md / design-principles.md / logging-standards.md
│   ├── release-process.md / audit-methodology.md
├── tutorials/ reference/          （随产品成型逐步编写）
├── contributing/                  贡献规范
└── archive/decisions/             立项期决策归档
```

## 五层之间的追溯关系

```
product/feature-spec（FR-*） ──引用──▶ domain（TSK-*/INV-*/ACC-*）
interaction/core-journeys（J*） ──覆盖──▶ FR-*
phases/phase-N（T N.x 任务） ──引用──▶ FR-* + 领域规则 + 旅程
PR 验收证据表 ──引用──▶ FR 场景编号（FR-…-A1）
```

规则变更时按引用反查受影响文档与旅程——这是"唯一事实来源"的执行机制：**规则只在一处定义，其余全部引用**。

## Diátaxis 四象限（面向用户与开发者的文档）

`tutorials/`（学习）、`how-to-guides/`（操作）、`reference/`（查阅）、`explanation/`（理解）继续服务产品成型后的用户与开发者文档；`product/ domain/ interaction/ phases/` 是产品定义与交付规格层，不属于四象限但与其互链。

## 文档事实基线

- 统一语言以 [ubiquitous-language.md](domain/ubiquitous-language.md) 为唯一权威来源；新业务概念必须先入表再写码。
- 签名算法参考 jiji262/douyin-downloader (MIT) 的 Python 实现，用 Rust 原生重写；盐值从 `sign_config.toml` 加载，换盐改配置即可，无需重新编译。
- 架构为纯 Rust 单进程（Tauri v2），**无 Python sidecar**——早期 PRD 中的 sidecar 方案已被决策推翻，一切以本仓库文档为准。
- 立项期的调研、旧 PRD 等一次性材料不进 `docs/`，归档在外部知识库（`D:\Onebox\AI-Builder\lumicatch-project\`，已被本仓库规格体系取代），决策索引见 [archive/decisions](archive/decisions/README.md)。
