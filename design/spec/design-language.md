# 拾光 LumiCatch · 设计语言规格（M6 视觉复兴）

> 规格权威：本文件是 T6.3 主题引擎 / T6.4 图标资产 / T6.5 UI 现代化的唯一实现依据。
> 上位约束：`AGENTS.md`（极低资源 / 静默 / 令牌层 / 禁手写 CSS / 禁 px 字号 / i18n / 证据纪律）+ M6 阶段包 §3 红线。
> 证据基线：T6.1 研究报告（`phases/evidence/m6/t6.1/report.md`，下称 T6.1）+ 现状锚点（main=2980e01）。
> 结论三态沿用 T6.1：**观察**=文件证据；**推断**=推理链；**未知**=证据不足。
> 本文件为「规格」（做什么 / 取什么值）；「为什么」见 `docs/explanation/design-language.md`。

---

## 0. 设计定位（一句话）

拾光不是「下载工具」，是**回忆管理助手**：把散落在各社交平台的喜欢，安静地收进自己的回忆里。
视觉语言 = **Mac 式现代桌面语言**（系统字体 / 宽松留白 / 柔和圆角 / 细边框轻阴影 / 克制动效 / 有温度的强调色），
情绪基调 = **暖、静、可信**。高频面排序：**浏览 > 检索 > 添加**（T6.1 §5），设计投资按此倾斜。

---

## 1. 色彩体系（oklch 语义令牌）

### 1.1 原则

- **唯一事实来源 = 令牌层**。组件只引用语义令牌（`bg-card` / `text-muted-foreground` / `text-favorite`），
  禁硬编码颜色、禁手写 CSS 绕过（AGENTS.md / design-principles.md）。
- **oklch 表达**：感知均匀，色相旋转 / 明度派生可用原生 CSS `oklch()` / `color-mix(in oklab, …)` 完成，
  **不引入颜色 manipulation 依赖**（阶段包 U4/U7；T6.3 同）。
- **语义令牌 ≠ 色值**：令牌名跨主题稳定，色值随主题变。新增语义动作色见 §1.3。
- 现状令牌层全灰度（chroma=0，`src/index.css:6-80`，观察）是「颜色单一」的根因；本规格为每主题注入完整色板。

### 1.2 令牌词表（跨主题稳定，T6.3 据此扩展 `index.css`）

保留现有全部令牌名（不破坏既有组件），分四组。**唯一例外/映射**：现存 `--spacing-sidebar`
（`src/index.css:93`）声明为布局令牌 `--sidebar-w` 的别名（`--spacing-sidebar: var(--sidebar-w)`，
单一事实来源 `--sidebar-w`），使现存 `w-sidebar` 工具类无需改类名即生效；夜航收拢态覆盖同一令牌。
详见 `themes.md` §2.4「侧栏宽度单一事实来源与现存工具类映射」。

| 组 | 令牌 | 用途 |
|---|---|---|
| 表面/文本 | `background` `foreground` `card` `card-foreground` `popover` `popover-foreground` | 画布 / 浮卡 / 弹层 |
| 交互 | `primary` `primary-foreground` `secondary` `secondary-foreground` `muted` `muted-foreground` `accent` `accent-foreground` `destructive` `border` `input` `ring` | 主/次/弱/悬停/危险/描边/焦点 |
| 侧栏 | `sidebar` `sidebar-foreground` `sidebar-primary` `sidebar-primary-foreground` `sidebar-accent` `sidebar-accent-foreground` `sidebar-border` `sidebar-ring` | Mac 侧栏 chrome |
| 图表 | `chart-1`…`chart-5` | 统计/平台分布 |

### 1.3 新增语义动作色（本阶段新增，T6.1 §2.3 photoprism 思想，oklch 重表达〔色相锚参照 photoprism 语义色〕）

现状仅 `destructive` 一个动作色，「收藏 / 喜欢 / 恢复」无情绪温度。新增四个语义动作色 + 各自前景：

| 令牌 | 语义 | 情绪 | 色相锚（oklch hue） |
|---|---|---|---|
| `favorite` / `favorite-foreground` | 收藏 / 星标（高频正向动作） | 暖金 | ~85–90 |
| `love` / `love-foreground` | 喜欢 / 心（情绪强调，仅情绪场景） | 珊瑚红 | ~25 |
| `add` / `add-foreground` | 加入收藏 / 添加 | 青绿 | ~182 |
| `restore` / `restore-foreground` | 恢复 / 撤销移除 | 绿 | ~159 |

- `remove`（移除）复用 `destructive`，不新增。
- 语义动作色**跨主题语义一致**（favorite 恒为暖金、love 恒为珊瑚），仅明度/ chroma 随浅深主题调对比。
- 用法约束：`love` 只用于情绪表达（喜欢/心动），不做常规按钮主色；常规主动作仍走 `primary`。
  参照 photoprism「love = emotional emphasis only」注释（T6.1 §2.3，思想）。

### 1.4 品牌色（图标 / 品牌资产专用，不进语义交互令牌）

实测现图标渐变（`phases/evidence/m6/t6.2/color-audit.txt`，观察）：左上 `#f87716` → 右下 `#fbba22`，对角。

| 令牌 | 值 | 说明 |
|---|---|---|
| `--brand-from` | `oklch(0.709 0.183 49.4)` ≈ `#f87716` | 暖橙起点 |
| `--brand-to` | `oklch(0.827 0.164 81.9)` ≈ `#fbba22` | 暖金终点 |

品牌渐变**保留**（用户要求保留暖色品牌资产），仅替换 X 形 mark（见 `icons.md`）。
`primary` 与品牌色同族但**不等于**品牌渐变：暖光主题 `primary` 色相/彩度取 elk 琥珀 `#cc7d24` 的 oklch 重表达
（h63.2 / C0.137，色值不受版权保护，T6.1 §2.6；MIT 思想），**明度取 0.59**（WCAG AA 调值，与 themes.md §2.1 / docs §5.2 一致）：
`oklch(0.59 0.137 63.2)`。

---

### 1.5 Tailwind 接线契约（P2-1，T6.3 照此注册）

- **新语义色**照现 `src/index.css:110-148` 的 `@theme inline` `--color-*` 模式注册，使 utility 可用：
  ```css
  @theme inline {
    --color-favorite: var(--favorite);
    --color-favorite-foreground: var(--favorite-foreground);
    --color-love: var(--love);
    --color-love-foreground: var(--love-foreground);
    --color-add: var(--add);
    --color-add-foreground: var(--add-foreground);
    --color-restore: var(--restore);
    --color-restore-foreground: var(--restore-foreground);
  }
  ```
  组件即可用 `text-favorite` / `bg-add` / `text-love-foreground` 等，不硬编码色值。
- **布局令牌**不注册为 color utility；组件以 `var()` 直消，或按需建一个 spacing/size utility。示例：
  ```css
  @theme inline { --spacing-card-pad: var(--card-pad); --spacing-grid-gap: var(--grid-gap); }
  /* 组件：className="p-card-pad gap-grid-gap"；或 style={{ padding: "var(--card-pad)" }} */
  ```
  网格最小列宽用 `grid-template-columns: repeat(auto-fill, minmax(var(--card-min), 1fr))` 直消。
- 侧栏宽度经 §1.2 别名由现存 `w-sidebar` 读取，不新增 utility。

---

## 2. 字体（系统栈精化，本阶段不捆绑任何字体）

### 2.1 决策

- **不捆绑字体**（阶段包 U4/U7；规避 T6.1 U4 捆绑字体许可风险）。零字体下载 = 零额外资源，符合极低资源。
- 现状系统栈已 Mac 友好（`src/index.css:88-90`，观察）；本规格按 **平台 × 语言 CJK** 精化
  （motrix `globals.css:192-241` 思想，MIT；T6.1 §2.1）。

### 2.2 基础栈（`--font-sans`）

```
ui-sans-serif, system-ui, -apple-system, "Segoe UI", Roboto, "Helvetica Neue", Arial,
"PingFang SC", "Hiragino Sans GB", "Microsoft YaHei", sans-serif
```
`--font-mono`：`ui-monospace, SFMono-Regular, Menlo, Consolas, "Liberation Mono", monospace`（保留现状）。

### 2.3 平台 × 语言 CJK 精化（`:lang()` 模型，思想参照 motrix）

在 `<html>` 上由 boot 管线写入 `data-platform`（`win32`/`darwin`/`linux`）与 `lang`（i18n 当前语言），
CSS 用 `:lang()` + `[data-platform]` 选择最合适的 CJK 字形，**不下载任何字体文件**：

| 平台 × 语言 | 首选 CJK 栈（系统已装则命中，否则回退） |
|---|---|
| darwin × zh-CN | `"PingFang SC"` |
| darwin × zh-TW | `"PingFang TC"` |
| darwin × ja | `"Hiragino Kaku Gothic ProN"` |
| darwin × ko | `"Apple SD Gothic Neo"` |
| win32 × zh-CN | `"Microsoft YaHei"` |
| win32 × zh-TW | `"Microsoft JhengHei"` |
| win32 × ja | `"Yu Gothic UI"` |
| win32 × ko | `"Malgun Gothic"` |
| linux × * | `"Noto Sans CJK SC"`（若已装）→ 回退基础栈 |

实现形态（示意，T6.3/T6.5 落地）：
```css
:lang(zh-CN) { --font-sans: ui-sans-serif, system-ui, -apple-system, "Segoe UI", "PingFang SC", "Microsoft YaHei", sans-serif; }
[data-platform="darwin"]:lang(zh-CN) { --font-sans: -apple-system, "PingFang SC", sans-serif; }
/* …其余平台×语言同构… */
```
- **字号一律 rem**，禁 px（AGENTS.md 红线；photoprism `root.css:27` 的 17px 是反面教材，T6.1 §6）。
- 字重：正文 400 / 中等 500 / 标题 600–650；不用超细字重（小屏可读性）。

### 2.4 字号阶梯（rem，沿用 Tailwind 默认 `text-*`，不新增 px）

| 令牌/类 | rem | px 等效(16 基) | 用途 |
|---|---|---|---|
| `text-xs` | 0.75 | 12 | 元信息：日期 / 作者 / 徽章 |
| `text-sm` | 0.875 | 14 | 正文 / 卡片标题 / 导航 |
| `text-base` | 1 | 16 | 详情正文 / 表单 |
| `text-lg` | 1.125 | 18 | 区块标题 |
| `text-xl` | 1.25 | 20 | 页面标题 |
| `text-2xl` | 1.5 | 24 | 空态主标题 / 情绪标题 |

行高：正文 1.5–1.6，标题 1.2–1.3。字距：中文不加 letter-spacing（CJK 特性），西文标题可 0.01em。

---

## 3. 间距 / 圆角 / 阴影

### 3.1 间距（rem 基准）

- `--spacing: 0.25rem`（保留现状，Tailwind spacing 基准）。
- 常用节奏：`gap-1`=0.25 / `gap-2`=0.5 / `gap-3`=0.75 / `gap-4`=1 / `p-6`=1.5rem。
- **密度令牌**（随主题变，见 themes.md）：`--card-pad`（卡内边距）、`--grid-gap`（网格间距）。
  组件用密度令牌而非写死，实现「暖光标准 / 夜航宽松 / 流式紧凑」。

### 3.2 圆角（`--radius` 基准 + 派生）

保留现状派生关系（`src/index.css:111-114`）：`--radius-sm = radius-4px`、`--radius-md = radius-2px`、
`--radius-lg = radius`、`--radius-xl = radius+4px`。**基准 `--radius` 随主题变**：

| 主题 | `--radius` | 气质 |
|---|---|---|
| 暖光 | 0.625rem | Mac 标准柔和 |
| 夜航 | 0.75rem | 影院更圆润 |
| 流式 | 0.5rem | 信息流更利落 |

> 派生式里的 `-4px/-2px/+4px` 是**圆角增量**（非字号），不违反「禁 px 字号」；T6.3 可改为 rem 增量以彻底统一。

### 3.3 阴影 / elevation（两档 + 深色调对比）

保留现状两档（`src/index.css:41-42,78-79`），深色主题提高不透明度保证可见：

| 令牌 | 浅色 | 深色 |
|---|---|---|
| `--elevation-1` | `0 1px 2px 0 oklch(0 0 0 / 0.05)` | `0 1px 2px 0 oklch(0 0 0 / 0.5)` |
| `--elevation-2` | `0 4px 8px -2px oklch(0 0 0 / 0.1), 0 2px 4px -2px oklch(0 0 0 / 0.06)` | `0 4px 8px -2px oklch(0 0 0 / 0.6), 0 2px 4px -2px oklch(0 0 0 / 0.5)` |

- 浮卡用 `elevation-1`，弹层/详情用 `elevation-2`。**不用大面积重阴影**（Mac 轻阴影气质 + 性能）。
- 夜航氛围层用**封面主色色场**（低 opacity）替代阴影营造沉浸，**不用 backdrop-filter**（见 §6）。

---

## 4. 动效（克制 + 双通道 reduced-motion）

### 4.1 时长 / 缓动

- **上限 250ms，ease-out**（阶段包 §1；T6.1 共识 §2）。常用档：hover 120–150ms / 展开 200ms / 主题切换 ≤250ms。
- 缓动统一 `ease-out`（`cubic-bezier(0, 0, 0.2, 1)`）；进入用 ease-out，退出可 ease-in。
- **只动 `transform` / `opacity`**（合成器友好），不动 `width/height/top/left/filter`（避免逐帧重排/重绘）。
- **无持续装饰动画**（阶段包红线）：禁 infinite pulse / rainbow / rotation / WebGL shader 空态
  （T6.1 §6 避免清单）。**例外**：功能性不定进度条 `app-progress`（`src/index.css:98-107`）是状态反馈非装饰，保留，
  但受 reduced-motion 全局 kill 约束（kill 时退化为静态「进行中」文案/图标）。

### 4.2 reduced-motion 双通道全局 kill（P0，补现状缺口）

现状**无**全局 reduced-motion kill（T6.1 §4 差距表，观察）。参照 motrix `globals.css:713-724` +
`reduced-motion-sync.tsx`（MIT，T6.1 §2.1）与 photoprism `root.css:57-60`（思想）：

- **通道 A（系统）**：`@media (prefers-reduced-motion: reduce)`。
- **通道 B（用户）**：设置项 `ui.reduceMotion`（`system`/`on`/`off`，默认 `system`），boot 写入
  `<html data-reduced-motion="true|false">`。`on` 强制 kill；`off` 强制保留；`system` 跟随通道 A。
- **全局 kill 规则**（任一通道命中即生效）：
```css
html[data-reduced-motion="true"], html[data-reduced-motion="true"] *,
html[data-reduced-motion="true"] *::before, html[data-reduced-motion="true"] *::after {
  animation-delay: 0s !important;
  animation-duration: 0.01ms !important;
  animation-iteration-count: 1 !important;
  transition-delay: 0s !important;
  transition-duration: 0s !important;
  scroll-behavior: auto !important;
}
```
- 语义：**kill 不是删除状态**，是把过渡时长归零——状态切换仍发生，只是不做动画（jellyfin JTransition
  「duration=0 但保留 transitionend」思想，T6.1 §2.4）。
- 滚动期可选 `suspendTransitions`（immich 思想，P2）：虚拟列表滚动时禁卡片过渡，停止后恢复。

---

## 5. 图标学（lucide 尺寸规范 + 最小尺寸保护 + 品牌 currentColor）

### 5.1 图标库

- **lucide-react（ISC，已是依赖）** 为唯一功能图标库；不新增图标依赖、不换库（T6.1 §3.2）。
- 品牌 mark **自绘 SVG**（本机无 HyperFrame，用户允许自绘；见 `icons.md`）。

### 5.2 尺寸规范（rem / Tailwind size-*）

| 场景 | 尺寸 | 说明 |
|---|---|---|
| 内联徽章 / 行内提示 | `size-3`（0.75rem） | 最小功能尺寸 |
| 导航 / 按钮 / 卡片动作 | `size-4`（1rem） | 默认（现状 `app-layout.tsx:48`） |
| 空态 / 强调 / 详情头 | `size-5`–`size-6`（1.25–1.5rem） | 情绪/引导场景 |
| 品牌 BrandLogo | 随字号 `1em`–`1.25em` | currentColor 可达 |

- **最小尺寸保护**：功能图标不小于 `size-3`；图标容器 `min-width: 1em` + `shrink-0` 防挤压
  （elk `unocss.config.ts:74-81` 思想，MIT；T6.1 §2.6）。
- 描边统一 lucide 默认 `stroke-width=2`；大尺寸（≥size-6）可降至 1.75 保持轻盈。
- **语义命名**：优先语义包装（如 `FavoriteIcon`）而非裸字形名，便于日后换库（motrix `createIcon` 思想，P2）。

### 5.3 BrandLogo：currentColor 可达（P0）

- 技法参照 motrix `motrix-logo.tsx:3-24`（MIT）：**单色 SVG 作 CSS mask + `bg-current` 着色**，
  或**内联 SVG `fill="currentColor"`**。两种都保证颜色随文本色 / 主题走。
- **禁 `<img src="*.svg">`** 承载品牌 mark（无法继承 currentColor）。
- 单色 mark 资产见 `design/assets/icons/marks/*.svg`（`fill="currentColor"`）。
- 应用图标（桌面/托盘）用**全彩渐变 master**（`design/assets/icons/lumi-*.svg`），与单色 BrandLogo 分工：
  前者品牌识别（暖渐变保留），后者随主题着色。

---

## 6. 性能预算（成文，P0，极低资源的具体化）

> 这是「极低资源消耗」在视觉层的可执行边界。T6.5 实现与 T6.6 审查按此验收。

| # | 预算项 | 规则 | 依据 |
|---|---|---|---|
| PB-1 | **滚动区零 backdrop-filter** | 虚拟列表 / 卡片网格 / 任何滚动容器**一律不透明**，禁 `backdrop-filter` | T6.1 共识：immich 全站仅 3 处 / photoprism 注释禁用 / jellyfin 用色场替代 |
| PB-2 | **半透明仅限静态 chrome 小面积** | 侧栏 / 顶栏可用半透明色 + 微妙渐变模拟 vibrancy；面积小、不随滚动重绘 | 阶段包 U8（本阶段纯 CSS 模拟）；motrix vibrancy 仅静态侧栏 |
| PB-3 | **占位用小数据 / 主色** | 封面占位 = 已缓存封面主色提取 → CSS 色场，或自写小解码器；**不引 thumbhash/blurhash npm**（本阶段） | 阶段包 U4/U7；immich Thumbhash / jellyfin blurhash 思想 |
| PB-4 | **hover 动作层按需挂载** | 卡片组织动作层 hover 才挂载、离开即销毁，省虚拟列表常驻 DOM | jellyfin GenericItemCard 思想（T6.1 §2.4）；现状常驻 `library-browser.tsx:1521` |
| PB-5 | **动效 ≤250ms + 只动 transform/opacity** | 见 §4；无持续装饰动画 | 阶段包 §1 |
| PB-6 | **reduced-motion 双通道 kill** | 见 §4.2；系统 + 用户设置 | motrix / photoprism 范式 |
| PB-7 | **零捆绑字体 / 零新 npm 依赖** | 系统栈；颜色用原生 oklch/color-mix | 阶段包 U4/U7 |
| PB-8 | **氛围层 = 色场非模糊** | 夜航沉浸感用封面主色低 opacity 色场（≈一张小 canvas / 纯 CSS），**零 backdrop-filter** | jellyfin Backdrop.vue 思想（T6.1 §2.4） |
| PB-9 | **图标 tree-shaking** | lucide 按需 import；可选加测试验证只打包用到的字形 | motrix icons/README 思想（P2） |
| PB-10 | **虚拟化保留** | 收藏库沿用现有 VirtualScroller；占位窗口化，视口外不渲染重 DOM | immich/photoprism 窗口化思想；现状已有基础 |

**vibrancy 平台降级矩阵（本阶段纯 CSS，原生留未来）**：

| 平台 | 本阶段（M6） | 未来阶段（原生，需依赖治理） |
|---|---|---|
| macOS | 半透明静态 chrome + 微妙渐变（CSS 模拟） | 原生 vibrancy（window-vibrancy 类 Rust crate） |
| Windows | CSS 半透明 / 不透明降级 | Mica/Acrylic（能力检测，不支持则不透明） |
| 低配 / `prefers-reduced-transparency` | **不透明**实色 chrome | 同左，永远有不出透明的退路 |

> 依据 streamyfin `PlatformBlurView.tsx:20-35`「能力检测→降级」范式（MPL，思想；T6.1 §2.5）。
> **不引入 window-vibrancy 等 Rust crate**（阶段红线：Rust 侧仅图标资产与 conf）。

---

## 7. 空态 / 敌意态设计原则（回忆助手语气）

- **三态分流**（motrix `empty-tasks.tsx:73-130` 思想）：空库 / 搜索无匹配 / 过滤无匹配，各自文案与视觉。
- **情绪化 + 可操作**：空态不是冷冰冰的 dashed 框（现状 `library-browser.tsx:1718`），
  用回忆助手语气 + 静态渐变/自绘插画 + 明确下一步（粘贴第一条链接 / 恢复库）。
  参照 photoprism「给原因 + 出路」（T6.1 §2.3）、immich Memories 情绪卡（思想）。
- **敌意态**（缺封面 / 加载失败 / 缺字段）：缺图 = 按媒体类型显示 lucide 图标 + 主题色底（jellyfin 缺图回退思想），
  不用纯灰块（现状 `library-browser.tsx:1660`）；加载失败给「重试」出路；文案不指责用户。
- 全部文案走 i18n（zh + en），禁 fixture/mock/样例字样进 dist（制品禁词门禁）。

---

## 8. 与现状的衔接（保留良好基础）

- **保留** `theme.ts` 管线语义：boot 预应用防闪烁 + chrome 同步 + 持久化失败不回滚 UI
  （`src/theme.ts:85-99,109-119`，观察；阶段包明确「良好基础，规格必须保留」）。扩展见 themes.md §4。
- **保留**令牌层三层分离（Token → Adapter → Primitive，design-principles.md），本规格只扩令牌词表与主题集。
- **保留** VirtualScroller / App* 原语 / i18n 管线；本阶段不重写框架。

---

*规格完。主题令牌表与自定义 schema 见 `themes.md`；图标决策见 `icons.md`；多端演进见 `multiplatform.md`；
「为什么」与许可合规见 `docs/explanation/design-language.md`。*