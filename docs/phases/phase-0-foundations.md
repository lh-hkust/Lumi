# Phase 0 — 基础设施（骨架先行）

> 阶段交付包：自包含。按 [Agent 交付工作流](../how-to-guides/developer/agent-delivery-workflow.md) 消费本文件。

| 字段 | 值 |
|------|-----|
| 版本目标 | v0.1.0 |
| 前置依赖 | 无（首个阶段） |
| 涉及需求 | FR-SH-01 托盘 · FR-SH-02 关闭到托盘 · FR-SH-08 多语言 · FR-SH-10 日志 · FR-SH-11 设置 · FR-SH-13 单实例 |
| 状态 | 规划中 |

## 一、阶段目标

搭出可信骨架：Tauri v2 + React 19 脚手架、单实例、配置存储、托盘常驻、日志与 i18n、设计系统、脚本与测试基建就位；此后各阶段只往骨架叠业务。**出口判据**：应用可启动、托盘常驻、双语即时切换、日志按日落盘脱敏、`check.sh` 一键全绿、二次启动被单实例拦截聚焦已有窗口。

## 二、范围

**做**：
- 工程脚手架：Tauri v2 + React 19 + TypeScript + TailwindCSS + shadcn/ui，Rust 模块骨架对齐 [架构总览](../explanation/architecture.md) 的 `src-tauri/src/` 目录结构。
- FR-SH-13 单实例锁；FR-SH-01/02 系统托盘与关闭到托盘；FR-SH-11 设置（SQLite settings 表 + 设置页骨架）；FR-SH-10 日志（tracing 四级分层 + 按日归档 + 30 天清理 + 脱敏过滤）；FR-SH-08 多语言（i18n 框架 + 中英双语空资源就位）。
- 设计系统三层落地（设计令牌 / 适配器 / App\* 原语封装）；`scripts/check.sh / dev.sh / build.sh` 封装；测试基建（fixture 目录与 golden 向量文件约定）。

**不做**：任何下载/签名/存储/账号业务逻辑（→ Phase 1 起）；托盘"粘贴并下载"与剪贴板监听（→ Phase 4，FR-SH-03）；通知（→ Phase 4）；自动更新、安装器、便携版、开机自启（→ Phase 4）；除深浅色主题外的视觉打磨（遵循 [设计系统](../explanation/design-principles.md) 三层即可）。

## 三、任务分解

### T 0.1 Tauri v2 + React 工程脚手架
- **目标**：`./scripts/dev.sh` 可启动的空壳应用；Rust workspace 与前端 src 结构对齐 architecture.md 的六个上下文模块根。
- **要点**：主窗口 960×640、最小 800×560（IA）；`src-tauri/src/{app,core,storage,platform,account,ui,utils}` 空模块骨架；tsconfig/ESLint/Prettier；scripts 先以最小链（fmt + clippy）就位，T 0.8 补全。
- **引用**：基础设施（无 FR 直接映射）；[架构总览](../explanation/architecture.md)、[信息架构](../interaction/information-architecture.md)。
- **验收**：dev 启动出规格尺寸窗口；`cargo build` 与 `pnpm build` 双侧通过；模块目录与 architecture.md 一一对应。
- **测试策略**：L1 编译门禁（scripts 最小链）。

### T 0.2 单实例与应用生命周期
- **目标**：FR-SH-13。二次启动检测到已有实例时聚焦主窗口并退出新进程。
- **要点**：tauri-plugin-single-instance；启动流程收敛到 `app/`（初始化顺序：日志→配置→托盘）；退出前确认留接口（本阶段无作业恒可直接退）。
- **引用**：FR-SH-13（../product/feature-spec/shell.md）。
- **验收**：FR-SH-13 全部场景；补充：开发模式连开两个实例，第二个进程退出且首个窗口被置前。
- **测试策略**：命令函数直调（IPC 层不依赖 WebView）；双实例启动为 L3 手动记录进证据表。

### T 0.3 SQLite 初始化与配置存储
- **目标**：FR-SH-11 的存储侧。打开数据库、settings 表、版本化迁移框架。
- **要点**：rusqlite；`schema_migrations` + 编号递增纯 SQL 脚本（失败即停，不引入通用迁移框架）；DB 访问经 tokio blocking 包装（I/O 不在渲染线程）；settings 键值读写 API + 类型化 IPC 命令。
- **引用**：FR-SH-11（../product/feature-spec/shell.md）。
- **验收**：设置写入→重启→读回一致；迁移脚本幂等重放安全；损坏 DB 文件给出用户可读错误（不 panic）。
- **测试策略**：内存 SQLite（`sqlite::memory`）表驱动测试 settings 读写与迁移序列。

### T 0.4 系统托盘与关闭到托盘
- **目标**：FR-SH-01/02。托盘常驻；窗口关闭 = 隐藏不退出。
- **要点**：Tauri v2 tray；菜单：打开主窗口 / 退出（暂停/恢复、粘贴并下载留占位，Phase 2/4 启用）；托盘图标状态位预留（下载中/闲时/熔断）；Linux WM 探测与降级。
- **引用**：FR-SH-01/02（../product/feature-spec/shell.md）；[信息架构](../interaction/information-architecture.md) §4。
- **验收**：FR-SH-01/02 全部场景；补充：关闭窗口后托盘仍在、进程存活；托盘"退出"为唯一退出路径之一（另一为任务栏退出）。
- **测试策略**：L3 手动三平台冒烟记录；菜单命令走可直调的 Rust 函数。

### T 0.5 日志基建
- **目标**：FR-SH-10。tracing 四级分层、按日归档、30 天清理（可配置）、脱敏。
- **要点**：tracing + tracing-appender 按日滚动（`app-YYYY-MM-DD.log`）；crash.log 独立 + 10MB 轮转；启动后清理任务；`redact` 过滤层统一处理 Cookie/msToken/UIFID/sessionid/API Key/URL token 参数（[日志规范](../explanation/logging-standards.md) 全表）；dev 加 console 输出。
- **引用**：FR-SH-10（../product/feature-spec/shell.md）；INV-ACC-01 的兜底过滤在此就位。
- **验收**：日志按日落盘；保留期外文件被清理；构造含敏感字段的记录输出为 `[REDACTED]`；四个级别按规范路由。
- **测试策略**：单测构造敏感字段日志断言脱敏输出（缓冲区捕获）；清理逻辑用注入时钟测试。

### T 0.6 设计系统三层
- **目标**：令牌/适配器/原语三层就位（[设计系统](../explanation/design-principles.md)），此后页面只能用 App\* 组件。
- **要点**：全局 Theme 唯一事实来源（语义化令牌，不硬编码色值）；AppButton/AppInput/AppDialog/AppTable/AppSwitch 原语（Switch 用胶囊）；深浅色即时切换；`rem` 相对字号。
- **引用**：无 FR（M0 DoD 项）；[设计系统](../explanation/design-principles.md)。
- **验收**：原语组件齐备且页面无直接 shadcn 引用（lint 规则或代码评审清单强制）；深浅色切换即时生效无闪烁。
- **测试策略**：L4 截图对比深浅两主题存 `docs/phases/evidence/m0/`；Storybook 或 demo 页供后续视觉回归。

### T 0.7 i18n 框架
- **目标**：FR-SH-08。中英双语框架就位、空/最小资源文件、切换即时生效。
- **要点**：i18next + react 绑定；`locales/{zh-CN,en-US}.json` 键约定；UI 文案经 i18n 键引用（IA-04）；语言项入设置落 settings 表；缺键检查进本地脚本。
- **引用**：FR-SH-08（../product/feature-spec/shell.md）；[统一语言](../domain/ubiquitous-language.md) 命名规约（UI 文案用中文列措辞）。
- **验收**：切换语言全站即时生效（含托盘菜单）；缺键在检查脚本中报错；无硬编码文案。
- **测试策略**：脚本扫描源码硬编码中文/英文字符串白名单外报错；键完备性测试（两语言键集相等）。

### T 0.8 设置页 UI 与 scripts 全量链
- **目标**：FR-SH-11 的 UI 侧；scripts 封装补全为全量检查。
- **要点**：设置页（App\* 组件）：语言、主题、日志目录/保留天数，分区为后续（下载/内容/通知/更新/激活）留位；`check.sh` 完整链 fmt + clippy -D warnings + test + build（注释拆分命令）；`build.sh` 占位（M4 产出制品）；fixture 约定 `tests/fixtures/`、golden 向量 `tests/fixtures/golden/**`（输入输出对照表）。
- **引用**：FR-SH-11（../product/feature-spec/shell.md）。
- **验收**：设置改动跨重启持久；`check.sh` 在干净 clone 上一键全绿（CI 不可用时的唯一门禁）；fixture/golden 约定写入 `docs/contributing/` 或 tests README。
- **测试策略**：L1 全链；设置读写经 T 0.3 内存 SQLite 测试复用。

## 四、技术要点与约束

- **插件选型**：single-instance / tray 本阶段启用；autostart / updater / notification / clipboard-manager 声明但禁用（Phase 4 启用）；锁插件 minor 版本，升级单独 PR。
- **迁移框架最小化**：只做"编号递增 + 失败即停"，禁止引入通用 ORM/迁移框架。
- **redact 是过滤层**：日志输出统一过 `redact`，禁止散点手动脱敏（Phase 3 Cookie 审计依赖此层）。
- **设计令牌唯一事实来源**：M0 之后新增页面使用裸 shadcn 组件视为缺陷（DoD 项）。
- **check.sh 是本地门禁**：CI 不可用是常态假设，须在干净 clone 一键跑通并输出各步摘要。
- Linux 部分 WM 下托盘行为差异：探测 + 降级，不静默失败。

## 五、里程碑验收清单

- [ ] M0 DoD（[milestones.md](../product/milestones.md)）：应用可启动/托盘常驻/双语切换/日志落盘；check.sh 一键跑；设计令牌与 App\* 封装层就位；单实例锁定。
- [ ] NFR 抽查：冷启动 <2s（开发机构建，计时方式与结果记入证据表）。
- [ ] FR-SH-01/02/08/10/11/13 验收场景全过（../product/feature-spec/shell.md）。
- [ ] 脱敏抽查：含 Cookie/msToken 的 DEBUG 记录输出均为 `[REDACTED]`。
- [ ] 设置持久化抽查：改语言 + 日志保留天数 → 重启 → 均保持。
- [ ] 阶段收尾按交付工作流第 6 节：证据归档 `evidence/m0/`、README 功能表/Change Log（双语）刷新、版本号同步 + Tag v0.1.0。

## 六、风险与回退

| 风险 | 缓解 |
|------|------|
| Tauri v2 插件 API 变动破坏骨架 | 锁 minor 版本；插件升级独立 PR + 全量 check.sh |
| 托盘在 Linux WM 下不可用 | 探测降级为"无托盘模式"（窗口关闭行为改为最小化），文档记录 |
| shadcn/ui 生成代码风格漂移 | 生成后统一走 lint + prettier，禁止手改生成物外的样式 |
| settings 迁移框架过度设计 | 评审门槛：超出"编号递增"即打回 |
