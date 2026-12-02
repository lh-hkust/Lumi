# Agent 交付工作流（如何自主推进一个阶段）

> 目标读者：负责实现某个阶段的 Coding Agent（及其组织者）。
> 前提：已收到一个阶段交付包（`docs/phases/phase-N-*.md`）。本指南定义你如何从"收到包"走到"验收通过、合入 main"。

## 0. 文档阅读顺序（收到阶段包后）

```
1. AGENTS.md                          ← 编辑事实与红线（最优先）
2. docs/product/README.md             ← 规格书写约定 + 编号体系
3. docs/domain/ubiquitous-language.md ← 概念语言（写码前必读）
4. docs/phases/phase-N-*.md           ← 本次任务（范围/任务/验收）
5. 涉及哪个域，再读对应文档：
   - 任务/调度 → docs/domain/task-model.md
   - 存储/账号 → docs/domain/library-and-account-model.md
   - UI 页面   → docs/interaction/*（IA → 旅程 → 反馈 → 错误）
   - 架构边界 → docs/explanation/architecture.md + docs/domain/context-map.md
```

阶段包自包含任务清单，但**规则细节以 domain/ 与 feature-spec/ 为准**——阶段包只引用不复制。

## 1. 就绪检查（Definition of Ready）

开工前确认，否则回报阻塞而不是自行假设：

- [ ] 阶段包中每个任务都映射到 FR ID，且该 FR 的验收场景完整
- [ ] 引用的 TSK-*/INV-* 规则编号在 domain 文档中存在且语义明确
- [ ] 无未决的"待定"标记（阶段包内 `TBD` 条目 = 阻塞项）
- [ ] 依赖的前置里程碑已合入 main（阶段包头部声明了前置）

## 2. 开发循环（每个任务）

```
创建分支 feature/<kebab-case>（从 main）
  → 实现任务（小步提交，Conventional Commits）
  → 自检（第 3 节验证金字塔，从 L1 向上）
  → 验收场景核验（第 4 节，产出证据表）
  → 交叉审查（另一个 subagent，按维度清单）
  → 修复 → 重跑自检
  → PR（描述含证据表）→ Squash 合并
```

规则：
- 一个任务一个 PR；PR 描述必须包含**验收证据表**（见第 4 节格式）。
- 禁止 `git add .`，逐文件暂存（AGENTS.md 红线）。
- 审查发现的设计级问题（规则冲突/边界遗漏）先改 domain 或 feature-spec 文档（同一 PR 内含文档修正），再改代码——**规格错了先修规格**。

## 3. 验证金字塔（自检顺序）

| 层 | 检查 | 命令/方式 | 说明 |
|----|------|----------|------|
| L1 | 编译与静态 | `./scripts/check.sh`（fmt+clippy+test+build） | 任何提交前必过 |
| L2 | 单元测试 | `cargo test` / `pnpm test` | 领域规则全覆盖（见下表） |
| L3 | 功能验证 | 场景驱动（fixture/mock 驱动的集成测试） | 离线可跑，不触真实平台 |
| L4 | 视觉验证 | 截图 → 分析 → 修正 | 仅 UI 任务；走 [设计系统](../../explanation/design-principles.md) 的闭环 |
| L5 | 真实链路冒烟 | 手动 + 记录（真实链接下载一次） | 仅里程碑末尾，不进 CI |

### 离线可测性映射（Agent 自主验证的核心）

| 领域规则 | 测试方式（全部离线） |
|---------|---------------------|
| 签名算法正确性 | **golden 向量**：固定输入 → 期望输出（来自 Python 参考实现跑出的对照表） |
| URL 解析 | 表驱动测试：链接样本 → 期望类型/ID |
| 命名模板 LIB-DIR-02/03 | 属性测试：随机元数据 → 断言路径确定性、非法字符清洗、ID 保留 |
| 判重 INV-LIB-01、游标 TSK-14/15 | 内存 SQLite + fixture 作品列表，断言跳过/补下/游标不推进 |
| 调度 TSK-01..10 | `tokio::time::pause()` 模拟时钟，断言触发/合并/补跑/闲时窗口 |
| Manifest INV-LIB-03/04 | 追加幂等 + 坏行容错测试 |
| 状态机（Run/Item/Session） | 状态转移表穷举测试：非法转移必须被拒绝 |
| 平台适配器 | **契约测试套件**：fixture 响应 → 标准 `WorkMeta`/错误枚举；新平台接入必须全绿 |
| 错误脱敏 INV-ACC-01 | 日志缓冲区模式匹配断言无 Cookie 明文 |
| IPC 命令 | Rust 侧直接调用命令函数（不经 WebView）断言 DTO |

> 平台真实接口只在 L5 冒烟。**任何依赖真实平台响应才能通过的测试都不允许作为验收条件**——外部依赖不可复现，Agent 无法自主验证。

## 4. 验收证据表（PR 描述必含）

阶段包每个任务列出的验收场景，逐条给出验证方式与结果：

```markdown
## 验收证据

| 场景 | 验证方式 | 结果 |
|------|---------|------|
| FR-DL-01-A1 粘贴短链 1s 内出预览 | L3 集成测试 `parse_short_link_returns_preview`（fixture 短链表） | ✅ pass (12ms) |
| FR-DL-11-A1 付费内容拒绝 | L2 单测 `paid_content_rejected`（fixture charge_info） | ✅ pass |
| J1 旅程视觉 | L4 截图 3 张（空态/预览/下载中）存 `docs/phases/evidence/m1/` | ✅ 人工核验 |
| NFR-FLW-01 UI 响应 <100ms | devtools performance 面板记录 | ✅ 83ms |
```

未自动化场景（L4/L5）必须留证据文件（截图/记录），路径写入 PR。**没有证据 = 未完成**。

## 5. 阻塞与变更流程

| 情况 | 动作 |
|------|------|
| 发现规格缺陷（验收场景不可实现/规则冲突） | 停止编码 → 提 PR 修 `feature-spec`/`domain` 文档（附原因）→ 评审后继续。**禁止"代码绕过规格"** |
| 发现任务间隐含依赖缺失 | 在阶段包 issue 登记依赖，任务重排序，不扩范围 |
| 外部不确定（平台行为与假设不符） | 记录为假设（`ASSUMPTION:` 注释 + issue），按假设实现 + 标注验证方式 |
| 无法达到某验收场景 | PR 标注未达成项 + 原因 + 建议处置；禁止静默降级验收标准 |

## 6. 阶段收尾（进入下一个里程碑前）

- [ ] 阶段包所有任务 PR 合并，`main` 上 `check.sh` 全绿
- [ ] 验收证据表汇总归档（`docs/phases/evidence/mN/`，或外部知识库后链接）
- [ ] L5 真实链路冒烟记录（含平台、链接样例时间、结果）
- [ ] 里程碑 DoD 清单（见 [里程碑](../../product/milestones.md)）逐项核对
- [ ] 文档刷新：README 功能表 / Roadmap / Change Log（双语）/ AGENTS.md（如有规范变更）
- [ ] 版本号同步 + Tag + 构建制品（NSIS/DMG，M4 起）
- [ ] 阶段包头部标记状态 `已完成 vX.Y.Z`，过程性问题归档外部知识库（不进 docs/）
