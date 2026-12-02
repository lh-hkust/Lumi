# Phase 3 — 账号与调度

> 阶段交付包：自包含。按 [Agent 交付工作流](../how-to-guides/developer/agent-delivery-workflow.md) 消费本文件。

| 字段 | 值 |
|------|-----|
| 版本目标 | v0.5.0 |
| 前置依赖 | Phase 2（v0.3.0 已合入 main） |
| 涉及需求 | FR-DL-05 我的点赞 · FR-DL-06 我的收藏 · FR-DL-07 关注列表选择（P2） · FR-AC-02 粘贴 Cookie · FR-AC-04 多账号 · FR-AC-05 登录态维护 · FR-AC-06 失效提醒 · FR-AC-07 任务绑定账号 · FR-SC-02 间隔调度 · FR-SC-03 闲时调度 · FR-SC-04 增量执行 · FR-SC-05 互斥合并 · FR-SC-06 错过补跑 · FR-SC-07 调度管理 · FR-LB-06 导入恢复 · FR-LB-08 对账补下 |
| 状态 | 规划中 |

## 一、阶段目标

交付差异化能力：多账号与登录态闭环、调度器（间隔/闲时/互斥合并/补跑）、"我的"下载、导入恢复与对账补下。**出口判据**：J3–J7 全部可用；调度语义全套模拟时钟测试全绿；Cookie 加密与脱敏审计通过；导入恢复幂等。

## 二、范围

**做**：FR-AC-04 多账号；FR-AC-02 粘贴 Cookie 与 FR-AC-01 完整体验（J4，基础版 Phase 1 已交付）；FR-AC-05/06 登录态维护与失效提醒；FR-AC-07 任务绑定账号；FR-DL-05/06 "我的"点赞/收藏；FR-DL-07 关注列表选择（P2）；FR-SC-02..07 调度全套；FR-LB-06 导入恢复；FR-LB-08 对账补下。

**不做**：通知（→ Phase 4）；自适应收缩 TSK-13（→ Phase 4）；TSK-10 电池保护（P2，随 Phase 4 评估）；cookies.txt（→ Phase 4）；新平台（→ Phase 5）。

## 三、任务分解

### T 3.1 多账号管理
- **目标**：FR-AC-04。账号页与 Account 聚合。
- **要点**：聚合结构见 [库与账号模型](../domain/library-and-account-model.md) §2.1；账号表存 Cookie **密文**（INV-ACC-01；密钥派生自 OS 凭据库，keyring 抽象统一三平台）；INV-ACC-02 多账号并存、独立加密；账号卡列表/添加/标签编辑/删除（IA-05 二次确认）；空态文案。
- **引用**：FR-AC-04（../product/feature-spec/accounts.md）。
- **验收**：FR-AC-04 场景；补充：同平台两账号 Cookie 互不可见；DB 文件中 Cookie 字段非明文。
- **测试策略**：加密往返 + keyring 抽象 mock（平台差异注入）；并发存取 Session 单测。

### T 3.2 登录方式与 Session 状态机
- **目标**：FR-AC-02；FR-AC-01 完整体验（J4）。
- **要点**：WebView 完整版：独立窗口轮询关键 Cookie → 加密入库 → 关窗；放弃/超时 → `aborted` 不留残账号；粘贴 Cookie：请求头解析 → 验证 → 入库，失败提示具体原因；Session 状态机按 [库与账号模型](../domain/library-and-account-model.md) §2.2。
- **引用**：FR-AC-02（../product/feature-spec/accounts.md）；旅程 J4（[核心旅程](../interaction/core-journeys.md)）。
- **验收**：J4 全步骤与 E（放弃无幽灵账号）；粘贴 Cookie 失败原因可区分；非法状态转移被拒绝。
- **测试策略**：状态转移表穷举测试；Cookie 解析表驱动（格式变体/坏行）；mock WebView 事件注入轮询路径。

### T 3.3 登录态维护与失效提醒
- **目标**：FR-AC-05/06。
- **要点**：ACC-01 检测（任务使用前 + 每日巡检）；ACC-02 失效：`session_expired` 事件 → 账号页 + 任务行标记（不弹窗），作业以"登录失效"失败**不静默重试**；ACC-03 软刷新：msToken 过期适配器静默刷新。
- **引用**：FR-AC-05/06（../product/feature-spec/accounts.md）；ACC-01/02/03 规则。
- **验收**：FR-AC-05/06 场景；补充：mock 平台返回登录失效 → 作业失败原因为"登录失效"且重试计数为零。
- **测试策略**：mock 适配器注入失效响应；巡检周期注入时钟；事件订阅断言（Shell 收到 session_expired）。

### T 3.4 任务绑定账号与"我的"下载
- **目标**：FR-AC-07 + FR-DL-05/06。
- **要点**：`DownloadTarget` 扩展 `my_likes`/`my_collections` + account_id 引用；创建前硬校验 Session `active`（J3 规约：不带失效 Session 创建注定失败的任务）；账号卡"下载我的点赞/收藏"入口；"我的"口径早停 + 逐条判重复用 Phase 2；适配器经 `provide_session` 契约取 Cookie。
- **引用**：FR-AC-07/FR-DL-05/06（../product/feature-spec/download.md、account.md）；旅程 J3；[上下文映射](../domain/context-map.md)。
- **验收**：J3 全步骤与 E；补充：失效账号的"下载我的收藏"被阻止且提示重新登录。
- **测试策略**：L3 场景驱动（Session 状态 × 创建请求矩阵断言放行/阻止）；"我的"翻页 mock 契约测试。

### T 3.5 关注列表选择（P2）
- **目标**：FR-DL-07。
- **要点**：账号卡"关注列表"入口：分页拉取（头像/昵称/简介）+ 搜索 + 增量加载（FB-02 骨架屏）；勾选集 → 每个作者一个 `author_posts` 任务（`following_selection` 展开，应用当前默认配置）；登录失效横幅 + 保留已加载数据（J7-E）。
- **引用**：FR-DL-07（../product/feature-spec/download.md）；旅程 J7。
- **验收**：J7 全步骤；补充：勾选 N 个作者创建后任务页出现 N 个任务。
- **测试策略**：mock 关注列表分页驱动选择/展开逻辑；L4 截图（网格 + 选中态 + 底部浮条）。

### T 3.6 调度器核心
- **目标**：FR-SC-02/03/05。
- **要点**：`scheduler/` 实现 `Interval`（TSK-01）与 `Idle`（min_gap 默认 4h）两种触发；互斥/合并/禁用/并发按 TSK-02..05（语义见 [任务模型](../domain/task-model.md) §4）；调度只算时机，经 `spawn_run(task) -> RunId` 契约触发。
- **引用**：FR-SC-02/03/05（../product/feature-spec/scheduling.md）；TSK-01..05。
- **验收**：FR-SC-02/03/05 场景；补充：interval <1h 被校验拒绝；合并后不堆积多次 Run。
- **测试策略**：`tokio::time::pause()` 模拟时钟全套（触发/间隔/合并/互斥/禁用）；任务模型 §8 用例逐条落测。

### T 3.7 补跑与闲时判定
- **目标**：FR-SC-06。
- **要点**：TSK-06..09 全部语义见 [任务模型](../domain/task-model.md) §4.3/4.4（补跑/让位/闲时判定/不中止）；键鼠/CPU 采样做成可注入数据源（sysinfo + 窗口事件近似，1s 轮询）。
- **引用**：FR-SC-06（../product/feature-spec/scheduling.md）；TSK-06..09。
- **验收**：FR-SC-06 场景；补充：错过 12h 只补跑一次；键鼠输入立即阻止新 Run 但不中止已启动 Run。
- **测试策略**：模拟时钟 + 假输入源/假 CPU 序列；闲时判定真值表驱动。

### T 3.8 计划页与调度管理 UI
- **目标**：FR-SC-07（J5）。
- **要点**：`/schedules` 页：任务列表（名称/目标/模式/下次运行/启停）、运行历史（每行统计）；"保存为定时任务"入口（J2 步 4）：模式卡片单选 + 自定义 <1h 禁用 + 原因提示；"上轮进行中，本次已合并"呈现（TSK-03）；空态文案。
- **引用**：FR-SC-07（../product/feature-spec/scheduling.md）；旅程 J5；[信息架构](../interaction/information-architecture.md) §2。
- **验收**：J5 全步骤与 E；补充：计划页数据与 task 表一致（启停即时生效）。
- **测试策略**：L3 场景驱动（模拟时钟推进断言下次运行显示）；L4 截图存 `evidence/m3/`。

### T 3.9 导入恢复与对账补下
- **目标**：FR-LB-06/08（J6）。
- **要点**：首启空库检测默认目录下 `manifest.jsonl`（不扫全盘）→ 欢迎页"恢复 / 全新开始"；导入：解析 → 幂等写 SQLite（INV-LIB-04）→ 文件核对 → 恢复报告（含缺失清单 + `redownload_missing` 开关）；坏行跳过报告行号；`library verify` 对账（[库与账号模型](../domain/library-and-account-model.md) §1.3）missing/orphan 处置；导入条目 `external: true`。
- **引用**：FR-LB-06/08（../product/feature-spec/library.md）；INV-LIB-02/04；旅程 J6。
- **验收**：J6 全步骤与 E；补充：同一 Manifest 导入两次条目数不变；坏行行号出现在报告。
- **测试策略**：幂等导入单测；坏行容错表驱动；对账 fixture（missing/orphan 混合目录树）。

## 四、技术要点与约束

- **调度测试全部离线**：`tokio::time::pause()` 是唯一验收途径；依赖真实时间的测试不得作为验收条件。
- **密钥管理**：Linux 无 Secret Service 时降级（密钥文件 + 0600）须在 PR 记录权衡，不得静默。
- **失效不重试是硬规则**（ACC-02）：防风控优先于完成率；"登录失效"为独立错误枚举。
- **触发器是唯一新增**：Phase 2 已固化任务模型，本阶段只叠触发器不改 Run/Item 语义（[milestones.md](../product/milestones.md) 风险缓冲）。
- 采样源可注入是闲时/补跑测试的前提，先做数据源抽象再实现判定。

## 五、里程碑验收清单

- [ ] M3 DoD（[milestones.md](../product/milestones.md)）：J3–J7 旅程可用；调度语义全套模拟时钟测试通过；Cookie 加密与脱敏审计通过；导入恢复幂等。
- [ ] 安全抽查：全量日志无 Cookie 明文（模式扫描，INV-ACC-01）；DB 落盘 Cookie 为密文。
- [ ] FR-DL-05/06/07、FR-AC-02..07、FR-SC-02..07、FR-LB-06/08 验收场景全过。
- [ ] ACC-02 失效不重试断言；TSK-06/07/08/09 各有模拟时钟测试通过。
- [ ] 崩溃注入：导入中途断电 → 重启续导无重复条目。
- [ ] P2 项（FR-DL-07）完成或显式记录延期决定。
- [ ] 阶段收尾：证据归档 `evidence/m3/`、文档刷新、Tag v0.5.0。

## 六、风险与回退

| 风险 | 缓解 |
|------|------|
| Cookie 加密跨平台差异大 | keyring 抽象 + 平台矩阵测试；Linux 降级显式记录权衡 |
| 调度语义组合爆炸 | 全规则先落为模拟时钟用例（用例先行），实现满足用例；TSK 逐条验收映射 |
| 闲时判定误报/漏报 | 采样源可注入 + 真值表测试；阈值常量集中可调 |
| 关注列表接口变动（P2） | 可延期不阻塞 v0.5.0（里程碑风险缓冲），入口保留占位 |
