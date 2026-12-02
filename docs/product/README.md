# 产品定义

> 产品是什么、给谁、做到什么程度——**What** 层。
> 业务规则与概念定义见 [领域模型](../domain/README.md)；交互行为见 [交互设计](../interaction/README.md)。

## 文档结构

| 文档 | 内容 |
|------|------|
| [产品简报](product-brief.md) | 定位、用户、场景、差异化、非目标 |
| [功能规格](feature-spec/README.md) | 全部功能需求 FR-*，含可验证验收标准 |
| [非功能需求](non-functional-requirements.md) | 资源/流畅/可靠/安全/合规指标 NFR-* |
| [里程碑](milestones.md) | M0–M5 阶段规划、版本号、发布标准 |

## 规格书写约定（保证 Agent 可验证）

1. 每条 FR 必须有**验收场景**，用 Given / When / Then 表述，且优先可自动化（离线测试优先，见 [Agent 交付工作流](../how-to-guides/developer/agent-delivery-workflow.md)）。
2. FR 引用领域规则（TSK-*/INV-*/ACC-*/LIB-*）而非重复其内容——单一事实来源。
3. 优先级：P0 阻断核心流程 / P1 首版应有 / P2 增值迭代。里程碑（M0–M5）只吸收 P0+P1。
4. FR ID 全局稳定：新增追加编号，需求取消标记 `废弃` 不复用编号。

## 需求编号空间

| 前缀 | 域 |
|------|-----|
| FR-DL | 下载 |
| FR-LB | 收藏库与管理 |
| FR-AC | 账号 |
| FR-SC | 调度 |
| FR-SH | 应用壳（托盘/安装/更新/i18n/激活/日志/设置/通知） |
| FR-PL | 平台支持矩阵与插件机制 |
| NFR-RES/FLW/REL/SEC/COM | 资源/流畅/可靠/安全/合规非功能需求 |
