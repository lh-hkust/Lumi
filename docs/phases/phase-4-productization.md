# Phase 4 — 产品化

> 阶段交付包：自包含。按 [Agent 交付工作流](../how-to-guides/developer/agent-delivery-workflow.md) 消费本文件。

| 字段 | 值 |
|------|-----|
| 版本目标 | v1.0.0 |
| 前置依赖 | Phase 3（v0.5.0 已合入 main） |
| 涉及需求 | FR-SH-03 剪贴板 · FR-SH-04 安装器 · FR-SH-05 便携版 · FR-SH-06 自动更新 · FR-SH-07 开机自启 · FR-SH-09 激活码 · FR-SH-12 通知 · FR-SC-08 自适应收缩（P2） · FR-LB-09 条目清理（P2） · FR-LB-10 标签（P2） · FR-LB-11 分组（P2） · FR-LB-12 库内预览（P2） · FR-AC-03 cookies.txt（P2） |
| 状态 | 规划中 |

## 一、阶段目标

把"可用"做成"可交付"：安装/卸载、便携版、自动更新、开机自启、激活码、通知齐备；性能 release 实测达标留证据；通过发布审查打 v1.0.0。**出口判据**："可以交给陌生人用"——全新机器安装→激活→下载→升级→卸载全旅程顺畅；三平台资源指标全达标（release 实测）；崩溃恢复演练通过。

## 二、范围

**做**：FR-SH-03 剪贴板监听（托盘"粘贴并收藏"激活）；FR-SH-12 通知（通知三问过滤）；FR-SH-04 安装器（NSIS/DMG）；FR-SH-05 便携版（portable 标记）；FR-SH-07 开机自启；FR-SH-06 自动更新（双通道）；FR-SH-09 激活码（设备指纹 + 离线验证）；FR-SC-08 自适应收缩（TSK-13，P2）；FR-LB-09 条目清理（P2）；FR-LB-10 标签、FR-LB-11 分组与 FR-LB-12 库内预览（P2；标签/分组为纯 SQLite 逻辑视图，预览用 WebView HTML5 video）；FR-AC-03 cookies.txt（P2）；性能实测与发布审查（NFR-RES/FLW、崩溃演练、L5 冒烟、[缺陷审查方法论](../explanation/audit-methodology.md) 双维度审查）。

**不做**：新平台（→ Phase 5）；业务功能新增（功能面冻结）；语言扩充（→ v1.x）；sign_config 远程分发（预留不实现）。

## 三、任务分解

### T 4.1 剪贴板监听与托盘激活
- **目标**：FR-SH-03。
- **要点**：clipboard-manager 插件监听复制（支持链接时按设置静默创建作业）；托盘"粘贴并下载"启用：读剪贴板 → 静默创建（识别失败发通知）、不抢焦点；Ctrl+V 复核（IA-02）；防抖（同链接重复粘贴走判重）。
- **引用**：FR-SH-03（../product/feature-spec/shell.md）；[信息架构](../interaction/information-architecture.md) §4。
- **验收**：FR-SH-03 场景；补充：复制非链接内容零动作零通知。
- **测试策略**：命令函数直调（剪贴板内容 → 创建决策矩阵）；监听行为 L3 手动记录。

### T 4.2 通知系统
- **目标**：FR-SH-12。
- **要点**：tauri-plugin-notification；事件映射（[反馈与进度](../interaction/feedback-and-progress.md) §2）：批量完成（新增 ≥1 条才通知，全 skipped 不打扰）+ 托盘角标；作业失败（一句话 + "查看"跳转）；通知三问内化为 notify 构造约束；通知开关与免打扰。
- **引用**：FR-SH-12（../product/feature-spec/shell.md）；`run_finished` 领域事件。
- **验收**：FR-SH-12 场景；补充：全 skipped 的 Run 不发通知（三问合规）。
- **测试策略**：通知条件表驱动（终态 × 新增数 × 免打扰 → 发/不发矩阵）；跳转路由 L3。

### T 4.3 安装器与卸载体验
- **目标**：FR-SH-04。
- **要点**：Windows NSIS + macOS DMG；安装向导（许可/路径自定义）；卸载询问"是否保留下载数据"（默认保留，[发布流程](../explanation/release-process.md) 卸载清单核对）；制品命名规范；`build.sh` 补全制品产出。
- **引用**：FR-SH-04（../product/feature-spec/shell.md）。
- **验收**：FR-SH-04 场景；补充：自定义路径安装后启动正常；卸载保留时 library_root 不被删、不保留时明确列出将删除目录。
- **测试策略**：三平台安装/卸载/重装 L5 矩阵记录进证据表；卸载目录存在性脚本断言。

### T 4.4 便携版与开机自启
- **目标**：FR-SH-05/07。
- **要点**：portable 标记（exe 同目录标记文件）→ 数据目录（DB/日志/配置）相对 exe，library_root 默认同根；便携与安装版共存不互踩（探测：标记优先）；tauri-plugin-autostart + 设置开关（默认关）。
- **引用**：FR-SH-05/07（../product/feature-spec/shell.md）。
- **验收**：FR-SH-05/07 场景；补充：便携版换目录后数据随行；自启开关与系统注册项一致。
- **测试策略**：数据目录解析真值表（标记 × 平台）；解压即用 L3 记录。
- **备注**：FR-SH-05 为 P2 可后置项，延期显式记录。

### T 4.5 自动更新
- **目标**：FR-SH-06。
- **要点**：updater 插件；内测/稳定双通道（endpoint + 公钥按通道）；私钥本地保管（备份写入 release-process）；应用内非阻断提示；校验失败报错不降级；有作业时更新确认。
- **引用**：FR-SH-06（../product/feature-spec/shell.md）；[发布流程](../explanation/release-process.md)。
- **验收**：FR-SH-06 场景；补充：内测先于稳定收到同一版本；签名不匹配包被拒。
- **测试策略**：本地 mock 更新服务（清单 + 签名包）驱动下载/校验/拒绝；通道选择单测。

### T 4.6 激活码
- **目标**：FR-SH-09。
- **要点**：设备指纹（稳定标识哈希）+ 离线签名验证；激活状态属 Shell 上下文（`app/` 独立模块，不 import 业务）；设置页激活入口；门控范围严格按 ../product/feature-spec/shell.md。
- **引用**：FR-SH-09（../product/feature-spec/shell.md）；[上下文映射](../domain/context-map.md)（Shell 职责）。
- **验收**：FR-SH-09 场景；补充：断网可激活（离线验证）；伪造签名码被拒。
- **测试策略**：签名验证表驱动（有效/过期/伪造/换机）；指纹稳定性（多次计算同值）；Shell 隔离依赖断言。

### T 4.7 前台负载自适应收缩（P2）
- **目标**：FR-SC-08（TSK-13）。
- **要点**：前台 CPU >60% 持续 1 分钟 → 闸门收缩 1（下限 1），恢复 5 分钟后还原（语义见 [任务模型](../domain/task-model.md) §4.5）；采样复用 Phase 3 数据源；托盘图标同步。
- **引用**：FR-SC-08（../product/feature-spec/scheduling.md）。
- **验收**：FR-SC-08 场景；补充：收缩/还原不中断已运行 Run（只影响新入闸）。
- **测试策略**：注入 CPU 序列（高载 1min → 收缩；恢复 5min → 还原）模拟时钟驱动。

### T 4.8 条目清理与 cookies.txt（P2）
- **目标**：FR-LB-09 + FR-AC-03。
- **要点**：库条目清理：对账结果处置（missing → 移除或补下；orphan → 登记或忽略/删除），破坏性操作 IA-05 二次确认；cookies.txt：Netscape 解析 → 验证 → 入库（失败提示具体原因，对齐 J4 变体）。
- **引用**：FR-LB-09（../product/feature-spec/library.md）、FR-AC-03（../product/feature-spec/accounts.md）；旅程 J4 变体。
- **验收**：FR-LB-09/FR-AC-03 场景；补充：清理后对账复跑无残留标记。
- **测试策略**：Netscape 表驱动解析（注释/HttpOnly/坏行）；清理事务回滚测试。

### T 4.9 标签、分组与库内预览（P2）
- **目标**：FR-LB-10 标签 + FR-LB-11 分组 + FR-LB-12 库内预览。
- **要点**：标签/分组为纯 SQLite 逻辑视图（tag/tag_entry/group/group_entry 表），不触碰文件路径（INV-LIB-06/07）；分组侧栏 + 标签筛选器进收藏页；批量打标（按作者/标签入组）；删除分组/清理标签不影响条目与文件（IA-05 防呆）。库内预览：卡片详情侧滑面板（J8 步 2b）——视频 WebView HTML5 `<video>` 播放本地文件、图集翻页、元数据摘要 + 文件位置；文件缺失态接对账入口。
- **引用**：FR-LB-10/11/12（../product/feature-spec/library.md）；[信息架构](../interaction/information-architecture.md) 收藏页；旅程 J8（../interaction/core-journeys.md）。
- **验收**：FR-LB-10/11/12 场景；补充：打标签前后路径逐字节一致；千条库打标签后筛选 <100ms；预览面板打开 <100ms。
- **测试策略**：筛选/重命名/多分组归属表驱动；路径确定性回归（复用 FR-LB-02-A1 用例）；预览播放/翻页/缺失态 L3 场景 + L4 截图。

### T 4.10 性能实测与发布审查
- **目标**：NFR 达标证据化 + 发布门禁。
- **要点**：release 三平台实测：安装包体积/内存/托盘 CPU/冷启动/列表 60fps（指标见 ../product/non-functional-requirements.md v1.0.0 列）；脚本可重复，结果表入 `evidence/m4/`；崩溃恢复演练（杀进程 → TSK-17 + 无半登记）；L5 冒烟；双维度审查记录；版本号同步 + Tag v1.0.0 + 制品。
- **引用**：[发布流程](../explanation/release-process.md) DoD；[缺陷审查方法论](../explanation/audit-methodology.md)。
- **验收**：实测结果表完整（无"口头达标"项）；不达标项列出原因与处置（禁止静默放宽指标）。
- **测试策略**：性能脚本可重复；审查结论归档。

## 四、技术要点与约束

- **激活码与业务隔离**：禁止反向依赖 core/storage/account（依赖检查进 check.sh 可选 lint）；激活失败不影响已下载库的本地可用性。
- **Updater 私钥**：本地保管 + 备份位置写入 release-process；公钥入客户端配置；丢失私钥 = 换通道（已知风险）。
- **性能实测硬门禁**：release 实测，dev 数据不算证据；不达标走"修复 → 复测"，不削减指标。
- **通知三问**为构造期约束：无法回答三问的通知不允许编写（PR 评审项）。
- 便携/安装数据互踩以"标记优先"探测规则统一裁决，写入 release-process。
- M4 功能面冻结：除 P2 六项（FR-SC-08、FR-LB-09..12、FR-AC-03）外不新增业务功能。

## 五、里程碑验收清单

- [ ] M4 DoD（[milestones.md](../product/milestones.md)）：安装/卸载/升级/便携版/自动更新/激活码/通知；三平台资源指标全达标（release 实测）；崩溃恢复演练。
- [ ] 发布审查：按 [缺陷审查方法论](../explanation/audit-methodology.md) 双维度审查，结论归档。
- [ ] FR-SH-03..07/09/12、FR-SC-08、FR-LB-09..12、FR-AC-03 验收场景全过（P2 项完成或显式延期记录）。
- [ ] L5 全链路冒烟记录（平台、链接样例、时间、结果）齐备。
- [ ] 通知三问合规抽查（全 skipped 不通知等）通过。
- [ ] 版本号同步 + Tag v1.0.0 + NSIS/DMG 制品 + Change Log（双语）。

## 六、风险与回退

| 风险 | 缓解 |
|------|------|
| Updater 签名私钥丢失/泄露 | 私钥备份流程先行（写入 release-process）；泄露则换通道公钥发版 |
| 便携版与安装版数据互踩 | 探测规则（标记优先）+ 共存矩阵测试；用户文档说明 |
| 性能指标低端机不达标 | 固定低端测试机复测；先 profile（tracing/tokio-console）定位再调闸门/缓存；不静默放宽 |
| 激活码离线验证被绕过 | 接受离线优先产品决策（不过度加固）；签名 + 设备指纹 deterrent 级别即可 |
