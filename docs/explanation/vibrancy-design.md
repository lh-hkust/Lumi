# 原生 vibrancy 设计（M7 T7.3 · 设计先行评审稿）

> Diátaxis · Explanation（理解）：本文回答「拾光为什么这样引入原生 vibrancy、不这样会怎样」。
> **状态：评审通过（Lead 2026-12-21，裁决记录 phases/evidence/m7/t7.3/design-review.md），实现已落地。**
> Lead 裁决（覆盖 §6.2 开放决策）：D-1 仅 Mica（Acrylic 留未来）；D-2 Win11 21H2 未文档化车道不启用→CSS
> （仅 ≥22523 官方 Mica），Win10 一律 CSS；D-3 二态 on/off 默认 on；D-4 仅主窗口（登录窗不动）；
> D-5 native sidebar alpha 0.65/0.6 真机调，夜航 content-card native 态必须不透明底（PB-2），
> conf transparent + macOSPrivateApi 经 R-1 真机验证定稿。
> 上游决策：[design-language.md](design-language.md) D6/§8/§9（M6 纯 CSS 模拟 vibrancy + 性能预算 + 能力降级矩阵）、
> [multiplatform.md](../../design/spec/multiplatform.md) §5（每项能力都有「不依赖它」的退路）。
> 依赖治理研究台账（观察/推断/未知三态 + 来源清单）：阶段包证据 `phases/evidence/m7/t7.3/dependency-research.md`。
> 本文引用的 crate 事实均出自该台账的一手来源（crates.io API / docs.rs 0.8.1 文档与源码页，2026-12-21 获取）；
> 设计提案以「推荐/候选」标注，裁决权在 Lead（开放决策见 §6.2）。

---

## 1. 目标与范围

### 1.1 为什么现在做原生 vibrancy

M6 的 D6 决策是「本阶段纯 CSS 模拟 vibrancy，原生留未来」——当时的阶段红线是 Rust 侧仅图标/conf，
且 Electron 专用件（electron-liquid-glass）Tauri 不可用。M6 已用**静态 chrome 半透明 + 微渐变 sheen**
（`src/index.css` 的 `--sidebar-sheen`，侧栏不透明底 + 小面积半透明叠加）交付了 Mac 式质感，并守住 PB-2。

M7 T7.3 把「未来」兑现为**增强**：在系统支持的平台上，用 OS 原生的材质合成
（macOS NSVisualEffectView vibrancy / Windows 11 DWM Mica）替代「CSS 模拟的玻璃感」，
获得 CSS 做不到的真实桌面透视与系统级浅深适配；**M6 纯 CSS 路径原样保留为降级档**。

### 1.2 范围（做什么 / 不做什么）

**做**：
- macOS 原生 vibrancy（`apply_vibrancy`，语义材质）；Windows 11 Mica（`apply_mica`，推荐默认，见 D-1）。
- 能力检测 → 降级链：原生 → M6 CSS 半透明 → 不透明（§3）。
- 前端令牌配合（原生态下静态 chrome 的 alpha 调整，§4.4）+ 设置开关（用户可关，i18n 全量，§4.5）。
- 与 `window_theme.rs` chrome 主题协调（材质随浅深，§4.3）。

**不做**（红线，沿用任务卡）：
- **不替换 M6 CSS 降级**——原生是增强档，关掉/不支持时 UI 回到 M6 现状（策略等价性验证的对象，§5.4）。
- **不在滚动区加模糊**——PB-1（滚动区/虚拟列表零 backdrop-filter）与 PB-2（半透明仅限静态 chrome 小面积）结构性守住（§5.2）。
- 不引 sidecar、不引 Python（AGENTS.md）；Linux 不做原生（compositor 管辖，crate 明示不支持）。
- 本阶段不做移动端/TV 原生效果（multiplatform.md 策略：移动端半透明→不透明降级）。
- macOS 26+ liquid glass（crate 0.8 已具备 `apply_liquid_glass`）列为未来候选，不在本阶段默认面（D-4）。

### 1.3 性能预算重申（极低资源的具体化）

| 预算 | 本设计的守法 |
|---|---|
| PB-1 滚动区零 backdrop-filter | 不新增任何 backdrop-filter；原生材质由系统合成器在窗口背后计算，**不采样应用自身滚动内容**（§5.1） |
| PB-2 半透明仅限静态 chrome | 原生态下半透明区域仍只有侧栏/顶栏；内容区（含夜航氛围色场）强制不透明底（§4.4 关键规则） |
| PB-5/PB-6 动效与 reduced-motion | 材质切换不做持续动画；reduced-transparency 信号直接降到不透明档（§3） |

---

## 2. 依赖治理研究结论（摘要）

> 完整台账（来源 URL、逐条观察/推断/未知、lock 对齐表）见 `phases/evidence/m7/t7.3/dependency-research.md`。

### 2.1 载体与版本

- **载体：`window-vibrancy` 裸 crate，版本线 `~0.8`（候选 0.8.1，2026-09-22 发布）**。
  Tauri 官方维护（tauri-bot 发布，Commons Conservancy 版权头）[观察]。
- **许可：Apache-2.0 OR MIT**（crates.io 版本级 license 字段 + 源码 SPDX 头双源一致）[观察]——
  双宽松许可任选其一，与本仓 MIT 兼容，无 copyleft 传染。
- **MSRV 1.77 ≤ 本仓地板 1.98.0**；edition 2021 与本仓一致 [观察] → 不触发 R4。
- **无 feature flags**（`features: {}`）[观察]：平台裁剪靠 crate 内部 `cfg(target_os)`，
  §6.1「features 关窄」天然满足——crate 本身已是最小面（970 行 Rust）。
- **不依赖 tauri crate**（唯一跨平台依赖是 raw-window-handle）[观察] → 与 tauri ~2.13 锁定线**零耦合**，
  无 tauri-plugin-* 的双侧版本对齐约束。
- 备选载体 `tauri-plugin-vibrancy`（同仓插件封装）：docs.rs 无此 crate、crates.io API 本轮被代理 TLS 拦截 →
  发布状态**未知**（U-1）；裸 crate 已是最小必要载体，不选插件（§6.1 选型原则）。

### 2.2 API 形态（0.8.1）[观察]

| 函数 | 平台门（crate 内部，源码核对） | 备注 |
|---|---|---|
| `apply_mica(window, dark: Option<bool>)` | Win11：build≥22523 官方 `DWMWA_SYSTEMBACKDROP_TYPE`；22000–22522 未文档化 `DWMWA_MICA_EFFECT=1029`；否则 `Err(UnsupportedPlatformVersion)` | dark=None 随系统；Some 时先设 immersive dark mode |
| `apply_acrylic(window, color)` | ≥22523 官方 transient backdrop；17763–22522 未文档化 SWCA | README 警告：Win10 1903+/Win11 22000 拖动/缩放卡顿 |
| `apply_blur(window, color)` | Win7 DWM blur-behind；≥17763 SWCA | README 警告：Win11 22621+ 拖动/缩放卡顿 |
| `apply_tabbed(window, dark)` | 仅 ≥22523 | Mica Tabbed 变体 |
| `apply_vibrancy(window, material, state, radius)` | macOS 10.10+（Sidebar 材质需 10.11+） | 19 种语义材质；AppearanceBased/Light/Dark 等已废弃 |
| `apply_liquid_glass(window, options)` | **整函数 cfg(macos)**，macOS 26+ | 0.8 新增；本阶段不启用（D-4） |
| `clear_*` | 同 apply | `clear_vibrancy` 返回 `Result<bool>` |
| `Error` | `UnsupportedPlatform` / `UnsupportedPlatformVersion` / `NotMainThread` / `NoWindowHandle` / `Win32Error{api,HRESULT}`（仅 windows） | 降级映射的权威输入（§3.2） |

所有函数接受 `impl HasWindowHandle`——Tauri v2 窗口直接可传（raw-window-handle 0.6，锁内已有 0.6.2）。
Linux：crate 明示不支持（效果由用户 compositor 控制）[观察]。

### 2.3 传递依赖影响（lock 对齐）

0.8.1 共 8 条 normal 依赖边，**全部命中本仓 Cargo.lock 既有版本线** [观察 req × 观察 lock，对齐判定为推断待实现轮实证]：

| 边 | req | 锁内现值 | 编译面 |
|---|---|---|---|
| raw-window-handle | ^0.6 | 0.6.2 | 全平台（tauri 已用） |
| windows-sys | >=0.60,<=0.61 | 0.61.2 | 仅 Windows（feature 并集或扩模块面，无新包） |
| windows-version | ^0.1 | 0.1.7 | 仅 Windows（crate 用它做版本门） |
| objc2 / objc2-app-kit / objc2-core-foundation / objc2-foundation / objc2-quartz-core | ^0.6 / ^0.3.2 / ^0.3 ×3 | 0.6.5 / 0.3.2 ×4 | 仅 macOS（入锁不参 Windows 编译，keyring/GTK 先例同形） |

dev-dep（tao/winit）不入依赖解析树。**结论（实现轮已实证）：lock 零新增包**——
tauri 2.13.0 自身在 Windows 与 macOS 两侧均已声明 `window-vibrancy =0.8.1`（target 门控），
故 0.8.1 在 pin 之前已在锁内且已在 Windows 编译面；直接 pin 的 lock diff 恰为两行
（lumicatch→window-vibrancy 与 lumicatch→windows-version 两条边，windows-version 0.1.7 亦先在锁）。
`cargo metadata --locked` 通过；两侧声明均无 features，feature 并集亦不变。

### 2.4 R 级判定

**R3 等价全验证面**（新增 Rust 直接依赖 = 选型动作，编译面/行为面变化；任务卡明示 R3+）：
独立专项 + 设计评审记录 + 许可双源证据 + **策略等价性验证**（off/不支持平台下 UI 与 M6 基线等价）+
`check.sh` 9/9 + lock 与 manifest 同提交、逐文件暂存 + `cargo audit`（vuln lane，U-5）。
不触发 R4（MSRV 内、不跨任何锁定线）。pin 注释须写明：为什么引、为什么裸 crate、零新传递包事实。

---

## 3. 平台能力降级矩阵（应用侧）

### 3.1 矩阵

原则沿用 multiplatform.md §5：**每项能力都有「不依赖它」的退路；降级不是残次品，是另一档完整体验。**

| 平台/条件 | 效果档 | 路径 | 验证状态 |
|---|---|---|---|
| macOS 10.11+（Sidebar 材质门） | **原生 vibrancy** | `apply_vibrancy`（材质候选见 §4.3） | 代码+cfg 交付；真机未执行（U-2，如实） |
| Windows 11 build≥22523（含 22H2=22621、23H2=22631） | **原生 Mica**（推荐默认） | `apply_mica(Some(dark))`，官方 DWM 路径 | **本机 22631 可真机验证** |
| Windows 11 22000–22522（21H2） | 原生 Mica（crate 内部未文档化 1029 车道）或 CSS（D-2 裁决） | crate 内部门自动选择 | 本机不可验（U-3） |
| Windows 10 1809+（17763） | **M6 CSS 半透明**（推荐；Acrylic 去留见 D-1/D-2） | 不调 apply_acrylic（SWCA 卡顿警告+未文档化） | M6 已发布行为 |
| Windows 10 <1809 / Windows 7 | M6 CSS 半透明 → 不透明 | crate 返回 UnsupportedPlatformVersion → 降级 | 应用实际最低 Win10（WebView2） |
| Linux / 其他 | M6 CSS 半透明 → 不透明 | crate UnsupportedPlatform → 降级 | — |
| 任意平台 + `prefers-reduced-transparency: reduce` | **不透明**（M6 已降 sheen；原生档也须退出） | 前端信号 → 通知 Rust clear → 不透明令牌 | 降级路径测试覆盖 |
| 任意平台 + 用户开关 off | **M6 CSS 半透明**（现状基线） | `clear_*` + 令牌回 M6 | 策略等价性验证对象 |
| 原生 apply 失败（任何 Error） | **M6 CSS 半透明** | warn + 状态上报 → 令牌回 M6 | 降级路径测试覆盖 |

### 3.2 能力检测 → 降级路径（单一权威 + apply-and-fallback）

**设计决策：不在应用侧重复造 OS 版本检测。** crate 内部已用 windows-version 做版本门
（17763/22000/22523，源码观察），应用侧再写一套 build 判断会制造第二权威、随 crate 升级漂移。
应用侧只做**策略门**（平台 cfg、用户开关、reduced-transparency），能力判定交给 crate，
以 **apply-and-fallback** 收敛：

```text
启动/切换 → 策略门（cfg + ui.vibrancy + reduced-transparency）
  ├─ 不允许 → state=css（M6 令牌）/ opaque
  └─ 允许 → run_on_main_thread(apply_*)
       ├─ Ok → state=native（前端换原生令牌）
       └─ Err → 按 Error 映射降级（一律 warn，绝不阻塞 UI）：
            UnsupportedPlatform        → css（Linux/非目标平台）
            UnsupportedPlatformVersion → css（Win10/旧 build）
            Win32Error{api,result}     → css + warn（DWM 拒绝，如合成被禁）
            NoWindowHandle             → css + warn（句柄异常）
            NotMainThread              → 主线程重试一次；仍失败 → css + warn
```

- 状态机三态：`native / css / opaque`，Rust 侧持有权威状态，前端经 IPC 读取/被事件通知（§4.6）。
- 降级永远落到 M6 现状或更保守档——**不存在「原生失败后白屏/黑屏」车道**（内容区自绘不透明底，§4.4）。
- 错误处理姿态沿用 `window_theme.rs`：warn-and-continue，窗口 API 打嗝不回滚 UI 内容主题。

---

## 4. 集成设计

### 4.1 Rust 侧模块与 cfg 门（设计骨架，非实现代码）

新增 `src-tauri/src/ui/vibrancy.rs`（与 `window_theme.rs` 并列的 ui 模块）：

- **cfg 门按平台 apply**：`#[cfg(target_os = "windows")]` 走 `apply_mica`；
  `#[cfg(target_os = "macos")]` 走 `apply_vibrancy`；其余平台编译期即无原生车道（state=css）。
- **窗口创建后、show 之前** apply：主窗口现 `visible: false`（tauri.conf.json 观察），
  setup 阶段窗口已创建未显示——在 show 前完成原生 apply，与 M6 boot 防闪烁管线同构（§4.2）。
- **主线程**：一律经 Tauri `run_on_main_thread`（AppKit 主线程要求；Error::NotMainThread 变体存在，
  Windows 侧源码未见线程检查，macOS 检查位置推断在 macos/mod.rs——两平台统一主线程最稳）。
- **可测缝**：仿 `WindowThemeSink` 模式定义 `VibrancySink` trait（apply/clear 决策 → 记录器/注入失败），
  状态机与 Error 映射表驱动单测，mock runtime 无 WebView（§7.1）。
- 依赖 pin（实现轮落地）：`window-vibrancy = "~0.8"`，注释按 §2.4 要求举证。

### 4.2 与 boot 防闪烁管线的衔接

M6 管线：`theme.ts applyPersistedTheme`（首帧前）→ class 切换 + `sync_window_theme` → show。
原生档扩展为：

1. setup：读 `ui.theme` + `ui.vibrancy` 行 → 策略门 → 主线程 apply（窗口仍隐藏）→ 记录权威状态；
2. 前端 boot：首帧前查询状态（IPC）→ 置 `html[data-vibrancy="native|css|opaque"]` → 再应用主题令牌；
3. show 窗口。任何一步失败 → 状态降 css，前端走 M6 令牌——**首帧永远是完整体验，无闪烁窗口**。

### 4.3 与 window_theme.rs 的协调（材质随浅深）

- **同一事实来源**：`ui.theme` 设置行不变（window_theme.rs 的唯一权威地位不动）。
  `sync_window_theme` 继续管 native title bar 的浅深强制；vibrancy 模块消费**同一解析出的 mode**。
- **Windows**：主题切换时重放 `apply_mica(Some(dark))`——dark 参数驱动 `DWMWA_USE_IMMERSIVE_DARK_MODE`，
  与 `set_theme` 的 chrome 强制同向（两者施加同一 DWM 属性的顺序/一致性是真机验证项，R-5）。
  `system` 偏好 → `dark=None` 随系统（与 window_theme 的 None 语义对齐）。
- **macOS**：语义材质（Sidebar/UnderWindowBackground）随窗口 effectiveAppearance 自动浅深 [推断，真机验证 U-2]；
  `set_theme` 已强制窗口 appearance，vibrancy 视图作为子视图跟随。若不跟随（真机发现），
  退路是切换时 clear+apply 按 mode 选材质——设计预留该车道，不预先实现。
- **登录窗口不在原生范围**（D-4）：`login_window_theme` 管线不动，登录窗保持不透明 M6 形态。

### 4.4 前端令牌配合（原生态 alpha 调整）

**关键规则：原生材质是整窗背后的系统层，「半透明仅限静态 chrome」靠 CSS 不透明底实现，而非靠材质分区。**
crate 的 apply_vibrancy/apply_mica 作用于整个窗口；应用侧用不透明内容区把材质「挡」在滚动区之外：

- `html[data-vibrancy="native"]` 覆盖块（新增，M6 令牌块一字不动）：
  - `html, body` 背景透明（让系统材质透出）——**仅 native 态**；css/opaque 态维持 M6 现状；
  - **侧栏/顶栏**底色换 alpha 版（候选：`--sidebar` 暖光 `oklch(0.97 0.012 78 / 0.65)`、
    夜航 `oklch(0.2 0.02 265 / 0.6)` 起步，真机调定，D-5）；`--sidebar-sheen` 去留见 D-5；
  - **内容区强制不透明底**：`.content-card` 与滚动容器铺 `--background`/`--card` 实色。
    **特别地，夜航现有 `.content-card { background: transparent }`（氛围色场车道）在 native 态必须改铺不透明底**，
    否则滚动区透出桌面材质 = 违反 PB-2，且氛围色场失去画布——这是本设计最容易踩的坑，显式成文；
  - 氛围色场（PB-8）保留，但叠加在不透明底上（静态纯色场，零 backdrop-filter 不变）。
- `data-vibrancy="css"`：M6 令牌原样（sheen 模拟档），**策略等价性验证的基线**。
- `data-vibrancy="opaque"`：reduced-transparency 档——sheen 移除（M6 已有 media query）、侧栏实色。
- 滚动区令牌/虚拟化/hover 动作层（PB-1/4/10）零改动。

### 4.5 设置开关（用户可关，i18n）

- 新增设置行 `ui.vibrancy`（settings 表，沿用 `ui.theme`/`ui.reduceMotion` 的键族风格）。
  值域推荐二态 `on/off`（on = 能力自动检测，不支持自动降 css；D-3 裁决是否三态）。
- 设置页「外观」组新增开关（与主题/减少动效并列），文案走 i18n：
  `src/locales/zh-CN.json` + `en-US.json` **全量**（现仅这两份 locale，观察），i18n gate 覆盖。
- off → Rust `clear_*` + 状态 css → 前端回 M6 令牌；**持久化失败不回滚 UI**（theme.ts 既有姿态）。
- 敌意态：设置行损坏/非法值 → 降级 css + warn，绝不阻塞（window_theme 的 corrupted-row 姿态同构）。

### 4.6 IPC 形态（草案）

- `sync_vibrancy(mode: String)`：主题切换时与 `sync_window_theme` 并列分发（theme.ts 同一 seam）；
  入参为解析出的 light/dark/system（严格域，仿 forced_theme_for_preference）。
- `get_vibrancy_state() -> { state: "native"|"css"|"opaque", reason?: String }`：boot 首帧前查询；
  降级发生时 Rust 主动事件通知前端换令牌（避免前端轮询）。
- 开关写入走通用 `set_setting` 路径（不新增持久化管线），写后分发 sync_vibrancy。
- conf 改造（实现轮）：主窗口 `transparent: true`（Windows/macOS 原生档需要）、
  macOS `macOSPrivateApi: true`（README 明示的 Tauri 集成三件套：html/body 透明 + windows[].transparent + macOSPrivateApi）[观察]。
  transparent 的副作用是风险项 R-1，真机验证后才定稿；若 Windows 侧副作用不可接受，
  退路是仅 macOS 开 transparent、Windows 维持 CSS（降级矩阵天然容纳）。

---

## 5. 性能与风险

### 5.1 原生 vibrancy vs CSS backdrop-filter（为什么原生反而更省）

| 维度 | CSS backdrop-filter（M6 禁用项） | 原生 vibrancy/Mica（本设计） |
|---|---|---|
| 采样对象 | **应用自身**滚动内容（每帧重采样） | **窗口背后的桌面**（系统合成器） |
| 触发时机 | 滚动/内容变化逐帧触发重绘 | 窗口移动/桌面变化时系统重算；**应用滚动不触发** |
| 执行者 | WebView 渲染管线（CPU/GPU 逐帧） | DWM / WindowServer（系统 GPU 合成，独立于应用帧） |
| 滚动区影响 | 逐帧重绘大头（PB-1 禁因） | 内容区不透明绘制覆盖，滚动帧与材质无耦合 |

[推断，材质语义 + 真机验证]：vibrancy 采样的是窗口背后的桌面而非 WebView 内容，
故收藏库滚动不会驱动模糊重算——这是「原生增强不违反极低资源」的核心论据，实现轮以帧时计量实证（§7.4）。

### 5.2 Mica vs Acrylic 的代价差（推荐 Mica 默认的性能依据）

- **Mica 是静态材质**：采样壁纸一次 + 主题 tint，无实时模糊——微软为低配设备设计的廉价材质 [推断，材质语义]。
  crate README 对 mica 无性能警告 [观察]。
- **Acrylic 是实时模糊**：SWCA 未文档化路径在 Win10 1903+/Win11 22000 有**官方 README 明示的拖动/缩放卡顿**
  （"microsoft needs to fix it (they probably won't)"）[观察]；Win11 22H2+ 官方 transient backdrop 路径改善但未实测。
- **blur 同理**：Win11 22621+ 拖动/缩放卡顿警告 [观察]。
- 结论：默认 Mica（静态、官方 API、无警告）；Acrylic/blur 的实时模糊与「极低资源 + 静默无干扰」冲突，
  本阶段推荐不引入（D-1）。PB-2 的「仅静态 chrome」在原生档由不透明内容区结构性保证（§4.4）。

### 5.3 风险登记（≤5）

| # | 风险 | 缓解/退路 |
|---|---|---|
| R-1 | transparent 窗口 + WebView2 副作用未实测（阴影丢失/缩放闪烁/DWM 交互） | 本机实测 + bench 计量；不可接受则 Windows 退 CSS（矩阵容纳），macOS 独立评估 |
| R-2 | macOS 全路径真机未验证（材质 appearance 跟随/主线程检查位置/liquid glass） | A4 如实记录未执行；代码+cfg 交付，真机留设备；不跟随则 clear+apply 退路（§4.3） |
| R-3 | 未文档化 API 车道长期稳定性（21H2 mica=1029 / Win10 SWCA；微软可能变更） | apply-and-fallback 兜底（任何 Win32Error → css）；默认面只走官方 DWM 路径（≥22523） |
| R-4 | feature 并集扩大 windows-sys 0.61.2 / objc2-app-kit 0.3.2 编译模块面 [推断] | 实现轮 cargo metadata + 构建实证；无新包、无版本线移动 |
| R-5 | apply_mica 的 dark 参数与 Tauri set_theme 双重施加 immersive dark mode 的顺序/一致性 | 真机浅深切换矩阵验证；必要时统一由 vibrancy 模块单点施加 |

### 5.4 降级保证（策略等价性）

原生档是**纯增量**：`ui.vibrancy=off`、不支持平台、任何 apply 失败 → UI 回到 M6 基线
（CSS 令牌 diff 为空 + 截图对照，R3 策略等价性验证方法）。不存在「原生失败后体验残缺」车道：
css 档是已发布 v1.5.0 的完整体验，opaque 档是 reduced-transparency 的完整体验。

---

## 6. 验收草案与开放决策

### 6.1 验收草案（映射任务卡 A1–A6）

| # | 验收 | 设计阶段状态 | 实现轮证据要求 |
|---|---|---|---|
| A1 | 设计文档评审记录 | **本文 + 台账已交付，待 Lead 裁决** | 评审结论回写本文 §6.2 |
| A2 | 依赖治理 R3+ 证据 | 许可/版本/lock 对齐/R 级判定已交付（台账） | pin 注释 + cargo metadata 零新传递包实证 + cargo audit + lock/manifest 同提交 |
| A3 | Windows Mica 真机截图 + 降级路径测试 | 本机 22631 具备官方 Mica 路径条件 | 浅/深 × 开关 on/off × 主题切换截图（含敌意设置行）；降级路径单测+真机 |
| A4 | macOS 路径代码 + cfg | 设计已定（§4.1/4.3） | 真机验证**留 macOS 设备，如实记录未执行** |
| A5 | 性能预算不回归 | PB-1/PB-2 守法设计（§1.3/4.4/5） | 滚动区零 backdrop-filter 断言 + 帧时对照（native vs css）+ 拖动/缩放观察 |
| A6 | 门禁 9/9 + 设置开关 i18n | i18n 面已定（zh-CN/en-US 全量） | check.sh 9/9 + i18n gate + artifact gate |

### 6.2 开放决策点（供 Lead 评审，≤5）

| # | 决策 | 选项 | 推荐 |
|---|---|---|---|
| D-1 | Windows 材质面：Mica vs Acrylic 默认 | (a) 仅 Mica；(b) Mica 默认 + Acrylic 用户可选；(c) Acrylic 默认 | **(a) 仅 Mica**——Acrylic 实时模糊 + SWCA 卡顿警告 + 未文档化 API，与极低资源冲突；官方 Acrylic 路径留未来 |
| D-2 | 边缘 Windows 车道 | Win11 21H2（22000–22522）未文档化 mica：放行/CSS；Win10 acrylic：放行/CSS | **21H2 随 crate 内部门放行**（失败自动降级，但标未验证车道 U-3）；**Win10 一律 CSS** |
| D-3 | 开关形态与默认值 | 二态 on/off（on=能力自动）vs 三态 auto/on/off；默认 on vs off | **二态、默认 on**（能力检测自动降级，用户可关回 CSS）；保守备选默认 off |
| D-4 | 作用范围 | 仅主窗口 vs 含登录窗口；macOS liquid glass（26+）本阶段 vs 未来 | **仅主窗口**；**liquid glass 未来**（crate 已具备，真机条件不足） |
| D-5 | 令牌与透明改造面 | native 态 sidebar alpha 候选值/sheen 去留/夜航 content-card 强制不透明/conf transparent+macOSPrivateApi | 按 §4.4 方案（alpha 0.65/0.6 起步真机调；sheen 候选保留；夜航不透明底为硬规则）；transparent 副作用 R-1 验证后定稿 |

---

## 7. 测试策略

### 7.1 Rust 单测（能力检测/降级逻辑，mock 无 WebView）

沿用 `window_theme.rs` 的 seam 范式（`WindowThemeSink` + RecordingSink + 注入失败 + mock runtime）：

- **状态机表驱动**：策略门（平台 cfg × ui.vibrancy × reduced-transparency × mode）→ 期望 state/apply 决策；
- **Error 映射表驱动**：五类 Error（含 Win32Error 注入）→ 期望降级 css + warn + 前端通知；NotMainThread 重试一次车道；
- **VibrancySink 记录器**：apply/clear 调用序列（主题切换重放、开关 off 清除、boot 时序）；失败 sink 不阻塞其余窗口；
- **敌意设置行**：ui.vibrancy 损坏/非法值 → 降级 css 绝不 panic（corrupted-row 姿态）；
- **IPC 域**：sync_vibrancy 严格解析域（仿 forced_theme_for_preference 的 readable error）。

### 7.2 Windows 真机（本机 Win11 23H2 build 22631）

- Mica 浅/深 × 三主题（暖光/夜航/流式）× 开关 on/off 截图矩阵（含空态/正常态/敌意态，AGENTS.md 证据律）；
- 主题切换（含 system 跟随）材质浅深一致性（R-5）；窗口拖动/缩放流畅度观察（Mica 无警告路径实证）；
- 降级路径真机：开关 off → M6 截图与基线对照（策略等价）；reduced-transparency 模拟 → opaque；
- 滚动帧时对照（native vs css，§7.4）；夜航氛围色场在不透明底上的呈现（§4.4 硬规则）。

### 7.3 本机不可执行路径（如实登记）

- Win11 21H2 未文档化 mica 车道、Win10 SWCA acrylic 车道（本机 22631，U-3）→ 留对应设备/CI；
- macOS 全路径（无 Mac，U-2）→ 代码+cfg 交付，真机验证留设备，**记录未执行**（任务卡 A4）。

### 7.4 性能不回归

- PB-1 断言：滚动区/虚拟列表零 backdrop-filter（M6 验收范式沿用）；
- 帧时计量：bench lane（`bench-fixture` feature，RES-03/FLW-02 离线计量车道）对照 native vs css 滚动帧时；
- 窗口拖动/缩放主观+录屏观察（Mica 静态材质预期无卡顿；若现卡顿 → 降级矩阵兜底 + 登记）；
- 门禁 9/9 全链（含 i18n gate / artifact gate）。

---

## 8. 证据与未知登记

### 8.1 证据索引

- 治理台账：`phases/evidence/m7/t7.3/dependency-research.md`（来源 S1–S12，观察/推断/未知三态）
- 原始快照：`phases/evidence/m7/t7.3/raw/`（crate 元数据 / 依赖边 / lock 对齐 grep / windows.rs 能力门摘录）
- 现状锚点：`src-tauri/src/ui/window_theme.rs`（seam 范式/主题权威）、`src/index.css:87-91,150-152,428-467`
  （M6 sheen 令牌与夜航透明 content-card）、`src-tauri/tauri.conf.json`（主窗口 visible:false、无 transparent/theme）、
  `src-tauri/Cargo.toml`（pin 注释先例/MSRV 地板）、`src-tauri/Cargo.lock`（版本线对齐）。

### 8.2 未知（≤5，与台账 §6 对齐）

| # | 未知 | 处置 |
|---|---|---|
| U-1 | tauri-plugin-vibrancy 发布状态/许可（代理 TLS 拦截 + docs.rs 无此 crate） | 不阻塞（裸 crate 已验证）；将来发布再评估 |
| U-2 | macOS 真机行为（材质 appearance 跟随/主线程检查位置/liquid glass） | A4 如实记录未执行，留设备 |
| U-3 | Win11 21H2 / Win10 边缘车道真机行为 | 降级兜底；留设备/CI |
| U-4 | transparent + WebView2 副作用 | 实现轮本机实测；退路 Windows 退 CSS |
| U-5 | window-vibrancy 0.8.1 advisory 状态（vuln lane 本轮未跑，设计阶段未动 lock） | 实现轮 cargo audit 必跑 |

---

*评审已通过、实现已落地；实现与真机验证证据见 phases/evidence/m7/t7.3/（implementation-evidence.md）。*