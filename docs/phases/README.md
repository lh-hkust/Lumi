# 阶段交付包（Phases）

> 每个文件是一个自包含的阶段交付包，交给 Coding Agent 按 [Agent 交付工作流](../how-to-guides/developer/agent-delivery-workflow.md) 自主推进。
> 阶段划分与 FR 分配的唯一权威来源是 [里程碑规划](../product/milestones.md)；本目录只做任务化展开，与 milestones.md 冲突时以 milestones.md 为准并提 PR 修正。

## 阶段索引

| Phase | 名称 | 版本 | 前置依赖 | 涉及 FR 域 | 状态 |
|-------|------|------|---------|-----------|------|
| 0 | [基础设施](phase-0-foundations.md) | v0.1.0 | 无（首个阶段） | FR-SH-01/02/08/10/11/13 + 设计系统 + 测试基建 | 规划中 |
| 1 | [下载引擎](phase-1-download-engine.md) | v0.2.0 | Phase 0 | FR-DL-01/08/09/10/11 · FR-PL-01/06 · FR-LB-01/02/03 · FR-AC-01（基础） | 规划中 |
| 2 | [批量与增量](phase-2-batch-and-incremental.md) | v0.3.0 | Phase 1 | FR-DL-02/03/04 · FR-LB-04/05/07 · FR-SC-01 | 规划中 |
| 3 | [账号与调度](phase-3-accounts-and-scheduling.md) | v0.5.0 | Phase 2 | FR-DL-05/06/07 · FR-AC-02..07 · FR-SC-02..07 · FR-LB-06/08 | 规划中 |
| 4 | [产品化](phase-4-productization.md) | v1.0.0 | Phase 3 | FR-SH-03..07/09/12 · FR-SC-08 · FR-LB-09/10/11 · FR-AC-03（后四者 P2） | 规划中 |
| 5 | [平台扩展](phase-5-platform-expansion.md) | v1.x | Phase 4 | FR-PL-02/03/04/05（后两者 P2） | 规划中 |

## 依赖关系

```
Phase 0 基础设施 v0.1.0 ── 骨架可信：脚手架/单实例/托盘/日志/i18n/设置/设计系统/测试基建
   │
Phase 1 下载引擎 v0.2.0 ── MVP：J1 粘贴即下载（插件机制/签名/解析/流式下载/三层存储）
   │
Phase 2 批量与增量 v0.3.0 ── 从"个"到"库"（任务模型/翻页/并发闸门/增量游标/任务中心/库浏览）
   │
Phase 3 账号与调度 v0.5.0 ── 无人值守归档（多账号/登录态/调度器/导入恢复/对账）
   │
Phase 4 产品化 v1.0.0 ── 可以交给陌生人用（安装/更新/激活/通知/性能实测达标）
   │
Phase 5 平台扩展 v1.x ── 生态扩展（按"新平台接入轨"逐平台，验证插件承诺）
```

- 严格线性：Phase N 的开工前置是 Phase N-1 全部合入 main（阶段包头部声明）。不允许"边收尾边开工"，防止 main 上出现半成品叠加。
- 阶段内任务按依赖排序（阶段包三节）；任务间的隐含依赖缺失时按交付工作流第 5 节登记 issue 并重排序，不扩范围。

## 交付节奏

按 [Agent 交付工作流](../how-to-guides/developer/agent-delivery-workflow.md) 消费阶段包：

- **一个阶段 = 一个版本**：收尾执行工作流第 6 节（DoD 核对、证据归档、文档刷新、版本号四处同步 + Tag + 构建制品）。
- **一个任务 = 一个 PR**：阶段包任务粒度即 PR 粒度；PR 描述必含验收证据表（工作流第 4 节格式），无证据 = 未完成。
- **规则细节不复制**：阶段包只引用 [domain/](../domain/README.md) 规则编号（TSK-*/INV-*/ACC-*/LIB-DIR-*）与 [feature-spec/](../product/feature-spec/README.md) 验收场景；发现冲突先修规格再改码（AGENTS.md 红线）。
- **证据归档**：L4 截图与 L5 冒烟记录存 `docs/phases/evidence/m<N>/`；离线测试（golden 向量/表驱动/属性测试/tokio 时钟模拟/契约测试）是验收基线，依赖真实平台的测试不得作为验收条件。
- **状态流转**：`规划中` → `进行中`（首个任务开工时更新阶段包头部） → `已完成 vX.Y.Z`（里程碑 DoD 全过）。状态只记录在阶段包头部表格。

## 阶段包结构

每个 phase 文件统一格式：头部字段表（版本/前置/涉及需求/状态）→ 一、阶段目标（含出口判据）→ 二、范围（做/不做）→ 三、任务分解（T N.M：目标/要点/引用/验收/测试策略）→ 四、技术要点与约束 → 五、里程碑验收清单 → 六、风险与回退。

Agent 收到阶段包后的阅读顺序与就绪检查（Definition of Ready）见交付工作流第 0–1 节；P2 任务（FR-DL-07、FR-AC-03、FR-SH-05、FR-SC-08、FR-LB-09/10/11、FR-PL-04/05）为里程碑可延期项，延期决定须在阶段收尾时显式记录。
