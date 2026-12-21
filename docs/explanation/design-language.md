# 拾光设计语言 · 为什么这样设计

> Diátaxis · Explanation（理解）：本文回答「拾光为什么长成这样」。
> **独立可读**：不读任何过程报告，也能理解全部设计决策与其理由。
> 规格细节（实现取值）见仓内 `design/spec/`；本文是决策与理由的权威叙述。
> 证据基线：M6 参照研究（7 个开源项目 + 许可审计，锚点以 `项目 path:line` 引用）与现状代码（main=2980e01）。

---

## 1. 用户要求（本轮原话，设计的最高权威）

1. 现状不满：应用 icon「**像一把叉，像是表示程序出故障**」；界面「**颜色单一，布局比较古板**」。
2. 定位纠偏：不要局限在"工具类"软件的狭隘认知——社交平台媒体收藏器是一个 **「回忆管理助手」**，应该给人带来情绪。
3. 采用 **现代化设计语言、Mac 软件的 UI 设计语言**。
4. 支持 **自定义主题**，内置 **2~3 套不同主题**（甚至布局、宽度都可以不同）；或者按照不同社交媒体原生的布局形态。
5. 以 **PC 端为基础**，将来支持移动端（手机、平板）、大屏（TV）——设计必须为此预留。
6. **设计定稿后**，将用户要求 + 设计理念与决策形成 **项目文档**（即本文）。
7. 可借鉴本地开源项目；可使用其中 **符合开源协议** 的图标资源/代码，或自行绘制图标。
8. 前提约束不变：**极低资源消耗**。

这八条是全部决策的出发点。下文每个选择都回扣到其中一条或几条。

---

## 2. 定位 · 目标用户 · 高频功能

### 2.1 定位：回忆管理助手，不是下载工具

拾光的情绪任务是：**「把散落在各平台的喜欢，收进自己的回忆里」**。
下载/采集只是手段，**浏览与回味才是目的**。这决定了设计投资的方向：不是把「任务进度」做得多炫酷，
而是把「收藏库」做得让人愿意停留、愿意翻找、愿意会心一笑。

### 2.2 目标用户（三类，共享同一情绪任务）

| 用户 | 收藏什么 | 情绪诉求 |
|---|---|---|
| 灵感收藏者 | 设计/研究素材 | 随时找回「那个让我眼前一亮的东西」 |
| 创作者作品存档者 | 自己/他人的作品 | 可靠地保存，不被平台下架弄丢 |
| 生活回忆保存者 | 旅行/美食/瞬间 | 把散落的喜欢聚成「自己的回忆」 |

### 2.3 高频功能排序：浏览 > 检索 > 添加

设计投资按此倾斜（参照研究定位映射表的结论）：

1. **浏览（最高频）**：收藏库的封面/网格/时间轴体验——主题、卡片密度、氛围、空态情绪，都投在这里。
2. **检索**：快速筛选/搜索——克制的工具条、标签、搜索框，不抢浏览的视觉。
3. **添加**：无摩擦智能栏——粘贴链接即收，静默后台，不打断。
4. 任务/账号/计划是**低频工具面**：保持干净克制即可，不做情绪化装饰。

> 这条排序解释了「为什么空态/卡片/主题值得花大力气，而任务页保持朴素」。

---

## 3. 设计理念：三个「为什么」

### 3.1 为什么是 Mac 设计语言？

用户明确点名 Mac 语言。它的可取之处恰好与「回忆助手 + 极低资源」兼容：

- **系统字体栈**：零字体下载 = 零额外资源、零许可风险，且各平台原生字形最耐看。
- **宽松留白 + 柔和圆角 + 细边框轻阴影**：轻盈、安静、不压迫——适合「慢慢翻回忆」的心境。
- **克制动效（150–250ms ease-out）**：有反馈但不喧闹，符合「静默无干扰」。
- **有温度的强调色**：琥珀/珊瑚/暖金，而非冷冰冰的工具蓝。

**取法参照**：motrix 的 inset 浮动内容卡（`motrix src/renderer/layouts/app-layout.tsx:122-137`，MIT）——
侧栏底色铺满、内容区 `m-2 rounded-xl` 浮起，一步获得 Mac 式层次，成本极低（纯 CSS）。
我们采纳这个布局思想，但**不抄它的 WebGL 玻璃空态**（见 §8 性能预算）。

### 3.2 为什么要情绪化？

因为定位是「回忆管理助手」（用户要求 §2）。情绪化不是加动画，而是：

- **有温度的色彩**：暖光主题的纸白+琥珀，像旧纸张与台灯；夜航的深炭+暖金，像深夜影院。
- **回忆助手语气的文案**：空态不是「暂无数据」，而是「这里还很安静——把散落的喜欢，收进自己的回忆里」。
- **语义动作色**：收藏=暖金、喜欢=珊瑚、恢复=绿（§5.3），让正向动作有情绪温度。
- **图标讲产品故事**：萤光罐 = 把光收进罐子 = 收藏回忆（§7）。

参照 immich 的 Memories 情绪卡片与 PhotoPrism 的语义动作色（均为**思想**借鉴，AGPL 禁抄代码/素材）。

### 3.3 为什么要主题化（且布局/宽度可不同）？

用户要求 §4 明确「甚至布局、宽度都可以不同」。主题化满足两类诉求：

- **场景**：白天用暖光清爽浏览，深夜用夜航影院沉浸回味——同一份回忆，两种光线。
- **形态偏好**：有人爱网格墙（暖光/夜航），有人爱顺读信息流（流式 ~600px 时间轴）。

所以三主题**不只换色，还换布局/宽度/密度**（§5.1）。这也是「按不同社交媒体原生布局形态」的落地：
网格墙≈小红书/海报墙，时间轴≈信息流。

---

## 4. 设计决策逐项：选了什么 · 放弃了什么 · 为什么

> 每条绑定参照锚点或现状锚点。「放弃」项多来自性能/许可红线。

| # | 决策 | 选了什么 | 放弃了什么 | 为什么 / 锚点 |
|---|---|---|---|---|
| D1 | 色彩表达 | oklch 语义令牌，每主题完整色板 | 现状全灰度（chroma=0）；硬编码颜色 | 灰度是「颜色单一」根因（`src/index.css:6-80`）；oklch 感知均匀、原生可派生，不引颜色库 |
| D2 | 布局层次 | Mac inset 浮动内容卡 + 侧栏质感 | 现状 13rem 纯文本左栏、无层次（`app-layout.tsx:95-105`） | motrix inset 思想（MIT）；纯 CSS 低成本 |
| D3 | 字体 | 系统栈 + 平台×语言 CJK 精化，**不捆绑字体** | 捆绑 Inter/Figtree/GoogleSans | 零下载零许可风险；GoogleSans 专有（immich）、捆绑字体许可待核（研究 U4）；motrix CJK 栈思想 |
| D4 | 字号 | 一律 rem | px 字号 | AGENTS.md 红线；PhotoPrism `root.css:27` 17px 是反面教材 |
| D5 | 动效 | ≤250ms ease-out，只动 transform/opacity，双通道 reduced-motion kill | 持续装饰动画（pulse/rainbow/WebGL 空态）；elk 无 reduced-motion 的缺口 | 极低资源 + 静默；motrix/photoprism kill 范式 |
| D6 | vibrancy | 本阶段**纯 CSS 模拟**（半透明静态 chrome+微渐变） | window-vibrancy 等 Rust crate；electron-liquid-glass | 阶段红线 Rust 侧仅图标/conf；Electron 专用件 Tauri 不可用；原生留未来（§9 降级矩阵） |
| D7 | 氛围层 | 封面主色低 opacity **色场** | 滚动区/大面积 backdrop-filter | jellyfin Backdrop.vue 思想（零 backdrop-filter）；photoprism 已注释禁用 blur（性能撤退证据） |
| D8 | 封面占位 | 已缓存封面主色→CSS 色场 / 自写小解码器 | thumbhash/blurhash npm 包（本阶段） | 阶段 U4/U7 不引新依赖；小数据思想可自研；包留未来走依赖治理 |
| D9 | 卡片动作层 | hover 按需挂载/离开销毁 | 现状常驻 DOM（`library-browser.tsx:1521`） | jellyfin GenericItemCard 思想；省虚拟列表 DOM |
| D10 | 图标 | 自绘 SVG，保留暖渐变、替换 X mark | 现 X 形 mark；第三方品牌/专有图标 | 用户「像叉=故障」；自绘无许可风险；lucide(ISC) 已是依赖 |
| D11 | 主题机制 | 3 预设+system+自定义，merge 补缺兜底 | 单一 light/dark；自定义缺字段崩溃 | jellyfin/photoprism merge 思想；保留旧 theme.ts 管线语义 |
| D12 | 空态/敌意态 | 回忆助手语气+三态分流+可操作出路；缺图=类型图标+主题色底 | 冷 dashed 框；纯灰块占位 | motrix 三态/photoprism 给原因出路/jellyfin 缺图回退（思想） |
| D13 | 多端 | 令牌层预留 + 1080p 常量族/视口缩放/焦点防抖/平台变体/能力降级（成文不实现） | 现在就写多端代码 | 用户「PC 为基础将来多端」；streamyfin 范式（MPL） |

---

## 5. 三套内置主题：令牌表 + 布局差异

> 令牌名跨主题稳定（语义不变、色值随主题变）。完整实现取值见 `design/spec/themes.md`；此处为独立可读的权威表。
> 新增语义动作色 `favorite/love/add/restore`（+各自前景）是本阶段新增（D1/§3.2）。

### 5.1 布局/宽度差异（一眼可见）

| 维度 | 暖光 warm | 夜航 night | 流式 stream |
|---|---|---|---|
| 模式基 | light | dark | light |
| 气质 | 纸白+琥珀珊瑚 | 深炭+暖金 | 冷纸+青瓷 |
| 布局 | 标准卡片网格 + inset 浮卡 | 更宽海报墙 + 可收拢侧栏 + 封面色场 | **~600px 内容列 + 按收藏日期时间轴** |
| `--radius` | 0.625rem | 0.75rem | 0.5rem |
| `--content-max` | 自适应满宽 | ≤90rem | **37.5rem(≈600px)** |
| `--sidebar-w` | 13rem | 13rem/收拢4rem | 13rem |
| `--card-min` | 11rem | 13rem(大海报) | 100% |
| `--grid-gap` | 0.75rem | 1rem | 0.5rem |
| 密度 | comfortable | spacious | compact |
| 参照思想 | motrix inset / elk 干净 | jellyfin 海报墙 / photoprism lightbox | elk 600px 列 / immich 时间轴 |

### 5.2 核心语义令牌表（oklch）

> 每主题完整表（含 sidebar/chart/elevation）见 `design/spec/themes.md`；下表为关键交互/表面/动作色。

| 令牌 | 暖光 warm | 夜航 night | 流式 stream |
|---|---|---|---|
| `--background` | `0.985 0.006 85` | `0.17 0.02 265` | `0.98 0.005 200` |
| `--foreground` | `0.25 0.02 60` | `0.95 0.01 85` | `0.25 0.02 220` |
| `--card` | `1 0 0` | `0.22 0.02 265` | `1 0 0` |
| `--primary` | `0.59 0.137 63.2` | `0.82 0.14 85` | `0.59 0.09 190` |
| `--primary-foreground` | `0.15 0.03 63` | `0.2 0.03 70` | `0.15 0.02 190` |
| `--muted-foreground` | `0.52 0.03 65` | `0.7 0.02 265` | `0.52 0.02 210` |
| `--accent` | `0.94 0.04 75` | `0.3 0.03 265` | `0.94 0.03 190` |
| `--border` | `0.92 0.015 80` | `1 0 0 / 10%` | `0.92 0.01 200` |
| `--ring` | `0.59 0.137 63.2` | `0.82 0.14 85` | `0.59 0.09 190` |
| `--favorite` | `0.8 0.16 85` | `0.85 0.16 90` | `0.8 0.16 85` |
| `--love` | `0.65 0.19 25` | `0.72 0.18 25` | `0.65 0.19 25` |
| `--add` | `0.6 0.11 182` | `0.75 0.12 182` | `0.6 0.11 182` |
| `--restore` | `0.7 0.16 159` | `0.8 0.16 159` | `0.7 0.16 159` |
| `--sidebar` | `0.97 0.012 78` | `0.2 0.02 265` | `0.97 0.008 200` |

（表内省略 `oklch(…)` 包裹，值即 `L C h`。）

- **暖光 primary** 色相/彩度取自 elk 琥珀 `#cc7d24` 的 oklch 重表达（h63.2/C0.137，色值不受版权保护，MIT 思想）；
  **明度降至 0.59**（流式同降 0.59）以满足 WCAG AA：配合**深色墨 primary-foreground**（0.15）使按钮标签前景对 ≥4.5:1。
  love/add 前景 likewise 用深色墨（0.2），muted-foreground 降至 0.52。**所有 X/X-foreground 前景对 ≥4.5:1**
  （实测 `phases/evidence/m6/t6.2/color-audit-v2.txt`，全主题 sweep 最差 4.63）；night 原本达标未动。
- **品牌渐变**（图标专用）实测自现图标：`#f87716 → #fbba22` 对角，即 `oklch(0.709 0.183 49.4) → oklch(0.827 0.164 81.9)`。
- **语义动作色跨主题语义一致**：favorite 恒暖金、love 恒珊瑚、add 恒青绿、restore 恒绿，仅明度随浅深调对比。
  `love` 仅情绪场景，不做常规按钮主色（photoprism「emotional emphasis only」思想）。

### 5.3 为什么是这三套？

- **暖光**=默认浅色，承接「干净感」（elk/immich 思想），琥珀珊瑚有温度，是大多数用户的第一眼。
- **夜航**=深色影院，承接「海报墙沉浸」（jellyfin/photoprism lightbox 思想），暖金在近黑上高级且护眼。
- **流式**=信息流/时间轴，承接「~600px 顺读」（elk 固定列 + immich 时间轴思想），青瓷色冷静利落，适合按日期回味。
- 三套覆盖「浅/深/形态」三个正交维度，且**布局/宽度/密度确有差异**，满足用户「甚至布局宽度都可不同」。

---

## 6. 自定义主题 schema

### 6.1 可覆盖范围

自定义 = **选一个内置预设做底（base）+ 覆盖项（overrides）**。最小可覆盖集：

| 覆盖项 | 类型 | 约束 |
|---|---|---|
| `accentHue` | number | 0–360（越界取模），派生 primary/ring |
| `surfaceHue` | number | 0–360（越界取模），派生表面 hue |
| `radius` | rem | clamp 0.25–1.5rem |
| `density` | enum | comfortable/compact/spacious |
| `mode` | enum | light/dark（chrome 基） |
| `tokens` | map | 白名单语义令牌→合法颜色串（高级，可选） |

**派生规则（可机械实现，权威表见 `design/spec/themes.md` §3.1.1）**：
① `accentHue` 替换强调族 hue，L/C 保留 base 预设 primary 的 L/C；派生全集 = primary/ring/sidebar-primary/sidebar-ring，
chart-1 不随动。② `surfaceHue` 作用于 11 个表面族令牌（background/card/popover/secondary/muted/accent/border/input/
sidebar/sidebar-accent/sidebar-border）；foreground 族与语义动作色不随 surfaceHue/accentHue 动（可读性/语义锚）。
③ 跨 base mode：表面/foreground 族 L/C 取「mode × 令牌」常量表（light 锚暖光、dark 锚夜航），accent 族 L/C 仍取 base primary，
故任意 base+mode 组合可派生（设置页浅/深切换即此路径）。④ density→(card-pad, grid-gap, card-min) 三档数值表，light/dark 同值，
**仅 governs 自定义主题的 density 覆盖**（内置预设取 §2.4 authored 值，与已批准 mockup 一致）。
派生 accent 族后按**确定性对比度 guard** 自检 primary-foreground/primary（前景=该 mode 深墨常量 light 0.15 / dark 0.2）：
若 <4.5 将 primary L 以 +0.01 步长上调至 ≥4.5（上限 0.85，超限回退 base 预设 primary 对），ring/sidebar-primary/sidebar-ring 同步；
算法单调、有界、必终止（触发例：warm+dark L0.59→4.26，上调至 L0.61=4.62）。详见 spec themes.md §3.1.1。

### 6.2 JSON 形态（导入/导出同构）

```json
{ "schemaVersion": 1, "id": "custom-sunset", "name": "我的落日", "base": "warm",
  "overrides": { "mode":"light", "accentHue":30, "surfaceHue":60, "radius":"0.75rem",
                 "density":"comfortable", "tokens": { "--favorite":"oklch(0.82 0.17 90)" } } }
```

### 6.3 merge 补缺兜底 + 非法输入不崩溃

- 解析顺序：**预设完整表 → 覆盖派生 → tokens 逐令牌**；缺字段永远回退预设（jellyfin `theme.ts:59-62` /
  photoprism `themes.js:947-1003` merge 思想）。未来新增令牌，旧自定义自动补齐，不崩。
- 任何单点脏值只影响该点：损坏 JSON→回退默认预设；越界 hue→取模；非法颜色→丢弃该令牌；整体永远落到可用主题。
- `tokens` 值拒绝 `url(...)`/`expression(...)`/非颜色串（防注入）。

### 6.4 持久化 / 旧值兼容 / boot 防闪烁

- 键：`ui.theme`（沿用现键，值域扩为 `system/warm/night/stream/custom:<id>`，**兼容旧值 light/dark**）；
  `ui.theme.custom`（自定义定义集）；`ui.reduceMotion`（system/on/off）。
- **读时映射**：`light→warm`、`dark→night`、`system→system`（OS 浅→暖光、深→夜航）。旧值永远可读，降级安全。
- **保留旧 theme.ts 管线语义**（良好基础，阶段包明确保留）：boot 首帧前预应用防闪烁 + chrome 同步
  （`sync_window_theme` 以解析出的 light/dark 传入）+ **持久化失败不回滚 UI**（`src/theme.ts:85-99,109-119`）。

---

## 7. 图标决策

### 7.1 问题与保留

现图标 = 暖橙→暖金渐变圆角方块 + **白色 X 形 mark**，被读作「关闭/错误/故障」（用户原话 + 读图复核）。
**保留**暖渐变与圆角底（品牌资产）；**仅替换** X mark。

### 7.2 候选与推荐（自绘 SVG，≥3）

| 候选 | 图形 | 叙事 |
|---|---|---|
| **A 萤光罐（推荐）** | 罐盖+罐体剪影，罐内三粒萤光 | 把散落的喜欢收进一罐光里 |
| B 接住的光点 | 上扬弧光接住坠落光点 | 「拾」的动作本身 |
| C 棱镜书签 | 书签内嵌棱镜三角 | 收藏+光的折射 |
| D 光轨入匣 | 光轨落进开口匣 | 归档的轨迹 |

**推荐 A 萤光罐**，理由：
1. **情绪契合「拾光」**：罐=收藏库、萤光=被收进的喜欢，一个图形讲完产品定位。
2. **无 X/叉/故障误读**：闭合容器剪影，语义单向（收集/保存）。
3. **小尺寸可辨识**：16px 下「盖+圆腹」罐形仍独特（截图复核）；≥32px 三粒萤光清晰。
4. **品牌延续**：渐变/圆角底原样，老用户认得出「还是那个暖色方块」。

次选 B（16px 极限简洁最稳）。资产与多尺寸预览见 `design/assets/icons/`；
渲染证据 `phases/evidence/m6/t6.2/icons-preview.png`。

### 7.3 BrandLogo：currentColor 可达

应用内 BrandLogo 用**单色 mark**（`fill="currentColor"` 内联 SVG 或 CSS mask+`bg-current`，
motrix `motrix-logo.tsx:3-24` 技法，MIT），颜色随主题/文本色走；**禁 `<img src=*.svg>`**。
桌面/托盘应用图标用全彩渐变 master。二者分工：前者随主题着色，后者品牌识别。

---

## 8. 动效与性能预算（极低资源的具体化）

### 8.1 动效

- ≤250ms ease-out；只动 transform/opacity；无持续装饰动画。
- **reduced-motion 双通道全局 kill**：系统 `prefers-reduced-motion` + 用户设置 `ui.reduceMotion`，
  任一命中即把动画/过渡时长归零（状态仍切换，只是不动画）。参照 motrix `globals.css:713-724` 范式。
- 例外：功能性不定进度条是状态反馈非装饰，保留，但受 kill 约束。

### 8.2 性能预算（成文，T6.5/T6.6 按此验收）

| # | 规则 |
|---|---|
| PB-1 | **滚动区/虚拟列表零 backdrop-filter**，一律不透明 |
| PB-2 | 半透明仅限静态 chrome 小面积（侧栏/顶栏），纯 CSS 模拟 vibrancy |
| PB-3 | 封面占位=主色色场/小数据，不引 thumbhash/blurhash npm（本阶段） |
| PB-4 | hover 动作层按需挂载/离开销毁，省 DOM |
| PB-5 | 动效 ≤250ms、只动 transform/opacity、无持续装饰动画 |
| PB-6 | reduced-motion 双通道 kill |
| PB-7 | 零捆绑字体、零新 npm 依赖（颜色用原生 oklch/color-mix） |
| PB-8 | 氛围层=封面主色低 opacity 色场，零 backdrop-filter |
| PB-9 | lucide 按需 tree-shaking |
| PB-10 | 保留虚拟化，视口外不渲染重 DOM |

**为什么这些是红线**：参照研究的性能共识——immich 全站 backdrop-blur 仅 3 处、photoprism 把 blur 注释禁用、
jellyfin 用色场替代模糊。滚动区模糊是逐帧重绘大头，与「极低资源」直接冲突，故一律禁止。

---

## 9. 多端演进（PC → 手机/平板/TV，成文不实现）

- **总纲**：所有端共享同一套语义令牌+主题 schema；端差异只在布局常量与交互适配层。
  本阶段已把尺寸/密度/焦点做成令牌，为多端预留。
- **PC 断点**：900/1280/1440/1920——紧凑收拢侧栏、标准常驻、宽屏加列、超宽约束最大宽，任何断点不破版。
- **手机/平板**：侧栏→底部 tab；触控命中≥2.75rem；hover→长按/更多；半透明→不透明降级。
- **TV**（streamyfin 范式，MPL）：1080p 基准常量族（海报 300/横版 470）+ `scaleSize()` 视口缩放 +
  **焦点防抖 300ms**（防快速扫行加载每张图）+ crossfade 500ms + 平台变体文件（`*.tv.tsx`）+ 能力降级。
  夜航海报墙=TV 形态的 PC 预演；焦点环令牌+方向键导航预留。
- **能力降级矩阵**：vibrancy macOS 未来原生/Windows CSS 半透明/低配不透明；每项能力都有「不依赖它」的退路。
- 详见 `design/spec/multiplatform.md`。本阶段不写多端代码。

---

## 10. 许可合规声明（署名清单）

> 总规则：LumiCatch=MIT。**AGPL/GPL 参照只借鉴设计思想，禁抄代码/素材**；MIT/MPL 可复用但留署名（MPL 文件级隔离）。
> 思想不受版权保护；色值本身不受版权保护。以下逐条列明「用了什么、以什么形式、署名」。

### 10.1 思想借鉴（AGPL/GPL，禁抄表达，仅思想）

| 来源 | 许可 | 借鉴的思想（非代码/素材） |
|---|---|---|
| immich | AGPL-3.0 | 时间轴分组+月份跳转、小数据占位、Memories 情绪卡、滚动期 suspendTransitions |
| PhotoPrism | AGPL-3.0 | 语义动作色、影院主题令牌组、运行时主题注册+merge、空态给原因出路 |
| jellyfin-vue | GPL-3.0 | 色场替代 backdrop-filter、自定义色板 merge 迁移、hover 层按需挂载、缺图类型回退 |
| MoviePilot | GPL-3.0 | 仅产品级 IA 印象（前端源码本地缺失，未用任何代码/素材） |

**未复制**上述任何代码、图标、插画、字体。immich GoogleSans（专有）、empty-*.svg、photoprism 数字资产（专有协议）均已排除。

### 10.2 技法/代码参照（MIT，留署名）

| 来源 | 许可 | 复用形式 | 署名 |
|---|---|---|---|
| motrix (motrix-turbo) | MIT | inset 布局/CJK 字体栈/reduced-motion kill/CSS-mask logo 等**技法思想**；未逐行复制其代码 | © Dr_rOot / Motrix contributors (MIT) |
| elk | MIT | 暖琥珀色族（oklch 重表达）、600px 内容列、非侵入更新、图标防挤压、底部 tab 导航（NavBottom 思想，Phase 6 T 6.1 移动壳的自绘实现）**思想** | © Elk contributors (MIT) |

> 本阶段交付为**规格/自绘资产/mockup**，未把 motrix/elk 源码文件拷入本仓；实现阶段（T6.3/T6.5）若复用其代码，
> 须保留 MIT 署名与许可声明。**motrix 的 MIT 不覆盖其第三方资产**（NOASSERTION 玻璃图标/品牌图标/SFNS 字体/aria2 GPL），均已排除。

### 10.3 MPL（文件级隔离，思想自由）

| 来源 | 许可 | 复用形式 |
|---|---|---|
| streamyfin | MPL-2.0 | TV 常量族/scaleSize/焦点防抖/平台变体/能力降级**思想**（本阶段成文，未拷代码） |

> 未来若复用 streamyfin 代码，须**文件级隔离**（MPL 文件保持独立+保留 MPL 声明），不与 MIT 代码混同文件。
> streamyfin 的 SF Symbols 风格 PNG（Apple 专有）已排除。

### 10.4 自绘与已有依赖

- **图标四候选全部自绘**（无第三方素材）；渐变取自自家现图标实测色值。
- **lucide-react（ISC）** 已是依赖，功能图标沿用，保留其许可即可。
- **字体=系统栈**，零捆绑，规避一切字体许可风险。

---

## 11. 与既有文档的关系

- 本文是「为什么」；`design/spec/` 是「取什么值/怎么实现」；`design-principles.md` 是跨阶段的设计系统教训与三层分离。
- 本文不重复 process 报告；所有参照锚点可在对应开源项目本地副本按 `path:line` 复查。
- 实现分工：T6.3 主题引擎 / T6.4 图标资产 / T6.5 UI 现代化，均以 `design/spec/` 为唯一规格权威。

---

*本文档独立可读。设计定稿权在 Lead/用户；图标可在 A/B 间改选，资产均已备好。*