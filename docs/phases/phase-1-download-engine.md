# Phase 1 — 下载引擎（单作品链路）

> 阶段交付包：自包含。按 [Agent 交付工作流](../how-to-guides/developer/agent-delivery-workflow.md) 消费本文件。

| 字段 | 值 |
|------|-----|
| 版本目标 | v0.2.0 |
| 前置依赖 | Phase 0（v0.1.0 已合入 main） |
| 涉及需求 | FR-DL-01 单作品下载 · FR-DL-08 内容配置 · FR-DL-09 画质 · FR-DL-10 无水印优先 · FR-DL-11 付费拒绝 · FR-PL-01 抖音支持 · FR-PL-06 插件机制 · FR-LB-01 三层存储 · FR-LB-02 目录命名 · FR-LB-03 Manifest 写入 · FR-AC-01 WebView 登录（基础） |
| 状态 | 规划中 |

## 一、阶段目标

打通 MVP：粘贴抖音链接 → 识别 → 采集 → 流式下载 → 按模板落盘 → SQLite + Manifest 双写，UI 不阻塞，付费拒绝、失败原因可读；平台以插件机制接入（抖音首个）。**出口判据**：J1 全链路可用（粘贴 + 回车两次交互完成下载，含 E1/E2），文件按模板落盘且三层存储一致。

## 二、范围

**做**：FR-PL-06 插件机制（trait + 注册表 + 能力声明 + 契约测试骨架）；FR-PL-01 抖音适配器（URL 解析/原生签名四套 + ms_token/元数据采集/付费检测）；FR-DL-01 单作品执行管线；FR-DL-08/09 下载配置（快照固化）；FR-DL-10/11 无水印优先与付费拒绝；FR-LB-01/02/03 三层存储；FR-AC-01 基础登录（WebView 窗口、Cookie 加密入库；账号管理 → Phase 3）。

**不做**：批量翻页与 Task/Run/Item 持久化、并发闸门/退避熔断、增量判重、库浏览/搜索（→ Phase 2）；多账号与粘贴 Cookie（→ Phase 3）；剪贴板监听（→ Phase 4）；其他平台（→ Phase 5）。

## 三、任务分解

### T 1.1 平台插件机制与适配器契约
- **目标**：FR-PL-06。trait、注册表、能力声明、契约测试骨架。
- **要点**：`platform/mod.rs` 定义 `PlatformAdapter`（URL 解析/元数据采集/错误标准化/capability flags）；注册表是唯一需触碰的既有文件（[新平台接入轨](../domain/context-map.md)）；契约测试：fixture 响应 → `WorkMeta`/`PageBatch`/`AdapterError`，防腐层翻译平台错误。
- **引用**：FR-PL-06（../product/feature-spec/platform.md）；[上下文映射](../domain/context-map.md)。
- **验收**：FR-PL-06 全部场景；补充：mock 适配器走全管线，core/storage 零改动。
- **测试策略**：契约测试套件（mock 适配器全绿）；注册/查找表驱动测试。

### T 1.2 签名引擎 Rust 原生
- **目标**：抖音四套签名 + ms_token，与参考实现逐字节一致。
- **要点**：`platform/douyin/sign/`：websign、XBogus、XGorgon（App 接口）、ABogus（复杂度最高放最后）、ms_token；公式见 [签名引擎设计](../explanation/sign-engine-design.md)；盐值从 `sign_config.toml` 加载（禁止硬编码）；注释标注参考来源（MIT）；签名失败 → 降级 App 接口双链路。
- **引用**：FR-PL-01 支撑项。
- **验收**：golden 向量全绿（固定输入 → 输出逐字节一致）；换盐只改配置不重编译即生效。
- **测试策略**：golden 向量（参考实现在本机跑出输入/输出对照表存 `tests/fixtures/golden/sign/`）；逐算法表驱动。

### T 1.3 抖音 URL 解析器
- **目标**：表驱动识别六类链接 → `ParsedTarget`。
- **要点**：短链（302 展开）/视频/图集/用户主页/合集/音乐页；提取类型 + 标识（作者为 sec_uid）；识别 ≤1s；不识别返回内联原因（J1-E1）。
- **引用**：FR-DL-01 识别部分（../product/feature-spec/download.md）。
- **验收**：FR-DL-01 识别场景；补充：短链展开失败/跳转循环有明确错误枚举。
- **测试策略**：表驱动（链接样本 → 期望类型/ID），含文案夹链接/大小写/冗余参数。

### T 1.4 抖音元数据采集与付费检测
- **目标**：拉取作品详情归一化为 `WorkMeta`；付费检测即拒绝。
- **要点**：Web 接口优先、失败降级 App 接口（XGorgon）；`charge_info.is_charge_content` → `rejected`（可读原因）；无水印 `play_addr` 优先，不可得降级并记录水印标记；原始 JSON 留存审计。
- **引用**：FR-DL-10/11（../product/feature-spec/download.md）；[错误处理](../interaction/error-handling.md)。
- **验收**：FR-DL-10/11 场景；补充：付费拒绝时预览卡按钮禁用且文案明确（J1-E2）。
- **测试策略**：契约测试（fixture 详情响应 → `WorkMeta`/`AdapterError::PaidContent`）；付费 fixture 驱动拒绝断言。

### T 1.5 流式下载器
- **目标**：reqwest 流式写盘：256KB 分块、Range 续传、超时与吞吐地板。
- **要点**：连接超时 15s、读间隙超时 60s、吞吐地板 20KB/s（PCDN 慢节点放弃换候选）；`.part` + 原子重命名；进度字节计数（FB-01 节流）；I/O 全走 tokio 不进渲染线程。
- **引用**：FR-DL-01 下载部分；[架构总览](../explanation/architecture.md) 数据流。
- **验收**：中断后重试从断点续传（Range 生效）；慢节点在地板判定内被放弃。
- **测试策略**：本地 mock HTTP 驱动断流续传/超时/限速注入。

### T 1.6 文件管理与命名模板
- **目标**：FR-LB-02。命名模板引擎 + 路径确定性。
- **要点**：LIB-DIR-01/02/03 全量遵守（默认模板 `{date}_{title}_{id}`，规则见 [库与账号模型](../domain/library-and-account-model.md) §1.4）；目录层级：平台/作者/模式/作品层。
- **引用**：FR-LB-02（../product/feature-spec/library.md）。
- **验收**：FR-LB-02 场景；补充：同输入两次生成路径逐字节相等。
- **测试策略**：属性测试（随机元数据 → 确定性/清洗/ID 保留）+ 表驱动（保留名/Unicode/超长标题）。

### T 1.7 收藏库三层存储与双写
- **目标**：FR-LB-01/03。库条目登记 + Manifest 追加，写盘顺序不变式。
- **要点**：INV-LIB-05 顺序：`.part` → 校验 → 原子重命名 → 登记 → 追加 Manifest；INV-LIB-01 唯一性（登记返回 Created/Skipped/Conflict）；Manifest 行格式对齐 [数据模型](../explanation/data-model.md)；库根目录可配置。
- **引用**：FR-LB-01/03（../product/feature-spec/library.md）。
- **验收**：FR-LB-01/03 场景；补充：崩溃注入（写一半断电模拟）不留半登记；Manifest 只追加。
- **测试策略**：崩溃注入（顺序各步 kill 模拟）；并发登记同一作品断言只登记一次。

### T 1.8 下载选项与单作品执行管线
- **目标**：FR-DL-01/08/09/10/11。选项快照 + 管线编排。
- **要点**：`DownloadOptions` 值对象（内容开关/画质/命名模板）创建时快照固化；管线：解析 → 采集 → 付费检测 → 下载 → 登记；错误枚举 → i18n 文案；进行中状态内存态 + 进度事件。
- **引用**：FR-DL-01/08/09（../product/feature-spec/download.md）；[反馈与进度](../interaction/feedback-and-progress.md) 1.1/1.2。
- **验收**：FR-DL-01/08/09 场景；补充：只勾封面时仅落盘封面 + 元数据；失败时预览卡显示原因不白屏。
- **测试策略**：管线集成测试（mock 适配器 + mock HTTP，全离线）；选项快照表驱动。

### T 1.9 收藏页智能条 UI 与基础 WebView 登录
- **目标**：J1 旅程 UI 全链路；FR-AC-01 基础登录。
- **要点**：首页=收藏页（[信息架构](../interaction/information-architecture.md)）：常驻智能粘贴条 + "最近添加"网格（本阶段网格可为空态占位，库浏览完整版 → Phase 2）；全局 Ctrl+V 无需聚焦；预览卡（封面/标题/作者/类型徽章）内联展开于智能条下方；配置抽屉（开关/画质/命名预览）；进行中条目（字节进度）+ 完成 toast"已收藏 · 打开文件夹"（打开文件夹/查看详情）；E1 内联提示不弹窗、E2 付费禁用；WebView 独立登录窗口：轮询关键 Cookie → 加密入库（密钥派生自 OS 凭据库）→ 关窗，放弃不留残数据。
- **引用**：FR-AC-01（../product/feature-spec/accounts.md）；旅程 J1（[核心旅程](../interaction/core-journeys.md)）；[信息架构](../interaction/information-architecture.md)；[设计系统](../explanation/design-principles.md)（仅 App\* 组件）。
- **验收**：J1 全部步骤与 E1/E2；粘贴到收藏启动 ≤2 次交互；Cookie 密文落库、明文不落盘不进日志。
- **测试策略**：L3 场景驱动（粘贴样本 → UI 状态流转）；L4 截图 3 张（空态/预览/进行中）存 `evidence/m1/`；Cookie 密文 + 日志模式扫描断言。

## 四、技术要点与约束

- **纯 Rust 单进程红线**：无 Python、无 sidecar、无额外端口；签名是 Rust 原生，参考实现仅用于生成 golden 向量，不进运行时。
- **golden 向量生成**：本机用参考实现（jiji262 MIT）跑出固定输入/输出对照表存 fixture；不含真实 Cookie/Token。
- **双链路降级**（[milestones.md](../product/milestones.md) 风险缓冲）：签名失败 → 降级 App 接口，单链路失效不断整体。
- **盐值外部化**：`sign_config.toml`（换盐改配置不重编译）；远程拉取预留不实现。
- 下载/签名/文件 I/O 一律 tokio 异步，UI 只经 IPC 事件消费进度（FB-01 节流）；登录密钥派生走 OS 凭据库，Phase 3 复用同一抽象。

## 五、里程碑验收清单

- [ ] M1 DoD（[milestones.md](../product/milestones.md)）：J1 全链路；签名 golden 向量逐字节一致；按模板落盘、双写。
- [ ] NFR 抽查：链接识别 <1s；下载中 UI 60fps。
- [ ] FR-DL-01/08/09/10/11、FR-PL-01/06、FR-LB-01/02/03、FR-AC-01 验收场景全过。
- [ ] INV-LIB-05 崩溃注入测试通过（无半登记）。
- [ ] 三层一致性抽查：SQLite ↔ 磁盘 ↔ Manifest 对应。
- [ ] 收尾：证据归档 `evidence/m1/`（L4 截图 + L5 冒烟）、文档刷新、Tag v0.2.0。

## 六、风险与回退

| 风险 | 缓解 |
|------|------|
| 签名移植错误（尤其 ABogus） | golden 向量逐字节比对，先易后难；ABogus 阻塞时以其余三套 + 降级链路交付 |
| 平台换盐/Argus 门禁升级 | 盐值外部化 + Web/App 双链路；失效表现为明确错误非静默失败 |
| 无水印地址不可得 | 降级有水印 + 条目记录水印标记（"优先"非"必须"） |
| WebView 登录页风控 | 登录仅增强能力，J1 公开内容主路径不依赖登录 |
