# 拾光 · 内置主题与自定义主题规格（M6）

> 规格权威（T6.3 主题引擎实现依据）。上位：`design-language.md` + AGENTS.md + 阶段包红线。
> 三主题**布局/宽度有差异**（用户要求 §0.4），不只是换色。令牌名跨主题稳定（`design-language.md` §1.2）。
> 色值单位 oklch；`L C h`，alpha 用 `/ <pct>`。品牌色 `--brand-from/to` 见 design-language §1.4。

---

## 1. 主题总览（差异一眼可见）

| 维度 | 暖光 warm（默认浅色） | 夜航 night（深色影院） | 流式 stream（信息流/时间轴） |
|---|---|---|---|
| 模式基（chrome） | light | dark | light |
| 气质 | 纸白 + 琥珀/珊瑚，Mac inset 浮卡 | 深炭 + 暖金，海报墙沉浸 | 冷纸 + 青瓷，~600px 时间轴列 |
| 画布 | 暖纸白 | 近黑深炭 | 冷纸白 |
| 强调色相 | 琥珀 h≈63 | 暖金 h≈85 | 青瓷 h≈190 |
| 布局 | 标准卡片网格 + inset 浮动内容卡 | 更宽海报墙 + 可收拢侧栏 + 封面色场氛围 | **固定 ~600px 内容列** + 按收藏日期分组时间轴 |
| `--radius` | 0.625rem | 0.75rem | 0.5rem |
| `--content-max` | 自适应（flex 满宽） | 更宽（≤90rem，海报墙） | **37.5rem（≈600px）** |
| `--sidebar-w` | 13rem | 13rem 展开 / 4rem 收拢 | 13rem（窄视口可隐藏） |
| `--card-min` | 11rem | 13rem（大海报） | 100%（时间轴行，满列宽） |
| `--grid-gap` | 0.75rem | 1rem | 0.5rem（行距） |
| `--card-pad` | 0.5rem | 0.5rem | 0.75rem |
| 密度 | comfortable | spacious | compact |
| 参照思想 | motrix inset / elk 干净感 | jellyfin 海报墙 / photoprism lightbox | elk 600px 列 / immich 时间轴 |

> 布局差异落地（T6.5）：至少「内容宽度 / 侧栏形态 / 卡片密度」一项随主题变；本规格三项都给了差异。
> 流式时间轴**自研**（Lumi 已有 VirtualScroller 基础），按收藏日期分组 + 可选月份快速跳转（immich 思想，禁抄代码）。

---

## 2. 主题令牌表（完整 oklch）

> 每套 = 完整语义色板。`chart-*` 与 `elevation-*` 见 §2.4 公共表。
> **对比度保证：所有「X / X-foreground」前景对 ≥4.5:1（WCAG AA 常规文本，含 13px 按钮标签）**，
> 非仅正文。实测见 `phases/evidence/m6/t6.2/color-audit-v2.txt`（全主题全前景对 sweep，最差 4.63）。
> 浅色两套的 primary/love/add 前景为**深色墨**（深底浅字反之），以在中等明度动作色上达标。

### 2.1 暖光 warm（light）

| 令牌 | 值 |
|---|---|
| `--background` | `oklch(0.985 0.006 85)` |
| `--foreground` | `oklch(0.25 0.02 60)` |
| `--card` | `oklch(1 0 0)` |
| `--card-foreground` | `oklch(0.25 0.02 60)` |
| `--popover` | `oklch(1 0 0)` |
| `--popover-foreground` | `oklch(0.25 0.02 60)` |
| `--primary` | `oklch(0.59 0.137 63.2)` |
| `--primary-foreground` | `oklch(0.15 0.03 63)` |
| `--secondary` | `oklch(0.96 0.015 80)` |
| `--secondary-foreground` | `oklch(0.35 0.03 60)` |
| `--muted` | `oklch(0.96 0.012 80)` |
| `--muted-foreground` | `oklch(0.52 0.03 65)` |
| `--accent` | `oklch(0.94 0.04 75)` |
| `--accent-foreground` | `oklch(0.35 0.06 60)` |
| `--destructive` | `oklch(0.577 0.245 27.325)` |
| `--border` | `oklch(0.92 0.015 80)` |
| `--input` | `oklch(0.92 0.015 80)` |
| `--ring` | `oklch(0.59 0.137 63.2)` |
| `--favorite` | `oklch(0.8 0.16 85)` |
| `--favorite-foreground` | `oklch(0.3 0.06 70)` |
| `--love` | `oklch(0.65 0.19 25)` |
| `--love-foreground` | `oklch(0.2 0.04 25)` |
| `--add` | `oklch(0.6 0.11 182)` |
| `--add-foreground` | `oklch(0.2 0.04 182)` |
| `--restore` | `oklch(0.7 0.16 159)` |
| `--restore-foreground` | `oklch(0.25 0.05 160)` |
| `--sidebar` | `oklch(0.97 0.012 78)` |
| `--sidebar-foreground` | `oklch(0.3 0.02 60)` |
| `--sidebar-primary` | `oklch(0.59 0.137 63.2)` |
| `--sidebar-primary-foreground` | `oklch(0.15 0.03 63)` |
| `--sidebar-accent` | `oklch(0.94 0.035 76)` |
| `--sidebar-accent-foreground` | `oklch(0.35 0.05 60)` |
| `--sidebar-border` | `oklch(0.92 0.015 80)` |
| `--sidebar-ring` | `oklch(0.59 0.137 63.2)` |

### 2.2 夜航 night（dark）

| 令牌 | 值 |
|---|---|
| `--background` | `oklch(0.17 0.02 265)` |
| `--foreground` | `oklch(0.95 0.01 85)` |
| `--card` | `oklch(0.22 0.02 265)` |
| `--card-foreground` | `oklch(0.95 0.01 85)` |
| `--popover` | `oklch(0.24 0.02 265)` |
| `--popover-foreground` | `oklch(0.95 0.01 85)` |
| `--primary` | `oklch(0.82 0.14 85)` |
| `--primary-foreground` | `oklch(0.2 0.03 70)` |
| `--secondary` | `oklch(0.27 0.02 265)` |
| `--secondary-foreground` | `oklch(0.92 0.01 85)` |
| `--muted` | `oklch(0.27 0.02 265)` |
| `--muted-foreground` | `oklch(0.7 0.02 265)` |
| `--accent` | `oklch(0.3 0.03 265)` |
| `--accent-foreground` | `oklch(0.95 0.01 85)` |
| `--destructive` | `oklch(0.704 0.191 22.216)` |
| `--border` | `oklch(1 0 0 / 10%)` |
| `--input` | `oklch(1 0 0 / 15%)` |
| `--ring` | `oklch(0.82 0.14 85)` |
| `--favorite` | `oklch(0.85 0.16 90)` |
| `--favorite-foreground` | `oklch(0.25 0.05 80)` |
| `--love` | `oklch(0.72 0.18 25)` |
| `--love-foreground` | `oklch(0.2 0.04 25)` |
| `--add` | `oklch(0.75 0.12 182)` |
| `--add-foreground` | `oklch(0.2 0.04 182)` |
| `--restore` | `oklch(0.8 0.16 159)` |
| `--restore-foreground` | `oklch(0.22 0.05 160)` |
| `--sidebar` | `oklch(0.2 0.02 265)` |
| `--sidebar-foreground` | `oklch(0.92 0.01 85)` |
| `--sidebar-primary` | `oklch(0.82 0.14 85)` |
| `--sidebar-primary-foreground` | `oklch(0.2 0.03 70)` |
| `--sidebar-accent` | `oklch(0.28 0.025 265)` |
| `--sidebar-accent-foreground` | `oklch(0.95 0.01 85)` |
| `--sidebar-border` | `oklch(1 0 0 / 10%)` |
| `--sidebar-ring` | `oklch(0.82 0.14 85)` |

### 2.3 流式 stream（light）

| 令牌 | 值 |
|---|---|
| `--background` | `oklch(0.98 0.005 200)` |
| `--foreground` | `oklch(0.25 0.02 220)` |
| `--card` | `oklch(1 0 0)` |
| `--card-foreground` | `oklch(0.25 0.02 220)` |
| `--popover` | `oklch(1 0 0)` |
| `--popover-foreground` | `oklch(0.25 0.02 220)` |
| `--primary` | `oklch(0.59 0.09 190)` |
| `--primary-foreground` | `oklch(0.15 0.02 190)` |
| `--secondary` | `oklch(0.96 0.01 200)` |
| `--secondary-foreground` | `oklch(0.35 0.02 220)` |
| `--muted` | `oklch(0.96 0.008 200)` |
| `--muted-foreground` | `oklch(0.52 0.02 210)` |
| `--accent` | `oklch(0.94 0.03 190)` |
| `--accent-foreground` | `oklch(0.35 0.04 190)` |
| `--destructive` | `oklch(0.577 0.245 27.325)` |
| `--border` | `oklch(0.92 0.01 200)` |
| `--input` | `oklch(0.92 0.01 200)` |
| `--ring` | `oklch(0.59 0.09 190)` |
| `--favorite` | `oklch(0.8 0.16 85)` |
| `--favorite-foreground` | `oklch(0.3 0.06 70)` |
| `--love` | `oklch(0.65 0.19 25)` |
| `--love-foreground` | `oklch(0.2 0.04 25)` |
| `--add` | `oklch(0.6 0.11 182)` |
| `--add-foreground` | `oklch(0.2 0.04 182)` |
| `--restore` | `oklch(0.7 0.16 159)` |
| `--restore-foreground` | `oklch(0.25 0.05 160)` |
| `--sidebar` | `oklch(0.97 0.008 200)` |
| `--sidebar-foreground` | `oklch(0.3 0.02 220)` |
| `--sidebar-primary` | `oklch(0.59 0.09 190)` |
| `--sidebar-primary-foreground` | `oklch(0.15 0.02 190)` |
| `--sidebar-accent` | `oklch(0.94 0.025 190)` |
| `--sidebar-accent-foreground` | `oklch(0.35 0.03 190)` |
| `--sidebar-border` | `oklch(0.92 0.01 200)` |
| `--sidebar-ring` | `oklch(0.59 0.09 190)` |

### 2.4 公共表（chart / elevation / 布局令牌）

**chart（每主题一组，保持可区分）**

| 令牌 | warm | night | stream |
|---|---|---|---|
| `--chart-1` | `oklch(0.59 0.137 63)` | `oklch(0.82 0.14 85)` | `oklch(0.59 0.09 190)` |
| `--chart-2` | `oklch(0.6 0.11 182)` | `oklch(0.75 0.12 182)` | `oklch(0.7 0.13 159)` |
| `--chart-3` | `oklch(0.65 0.19 25)` | `oklch(0.72 0.18 25)` | `oklch(0.65 0.15 25)` |
| `--chart-4` | `oklch(0.7 0.16 159)` | `oklch(0.8 0.16 159)` | `oklch(0.75 0.12 85)` |
| `--chart-5` | `oklch(0.55 0.12 300)` | `oklch(0.7 0.12 300)` | `oklch(0.6 0.1 300)` |

**elevation**：浅色主题用 design-language §3.3 浅色列；night 用深色列。

**布局令牌（每主题）**

| 令牌 | warm | night | stream |
|---|---|---|---|
| `--radius` | `0.625rem` | `0.75rem` | `0.5rem` |
| `--content-max` | `none` | `90rem` | `37.5rem` |
| `--sidebar-w` | `13rem` | `13rem`（收拢 `4rem`） | `13rem` |
| `--card-min` | `11rem` | `13rem` | `100%`（行） |
| `--grid-gap` | `0.75rem` | `1rem` | `0.5rem` |
| `--card-pad` | `0.5rem` | `0.5rem` | `0.75rem` |

**侧栏宽度单一事实来源与现存工具类映射（P1-1）**：

- `--sidebar-w` 是侧栏宽度的**唯一事实来源**；现存 `--spacing-sidebar`（`src/index.css:93`）声明为其**别名**：
  `--spacing-sidebar: var(--sidebar-w);`（T6.3 在令牌层落地该别名行）。
- 现存 `w-sidebar` 工具类（Tailwind v4 spacing 命名空间，`src/layouts/app-layout.tsx:95` 读取）经此别名生效，
  **无需改组件类名**；组件接线/收拢态切换归 T6.5。
- 夜航收拢态（4rem）**覆盖同一令牌** `--sidebar-w`（别名随之生效），不引入第二个宽度令牌，避免漂移。

---

## 3. 自定义主题 schema（可覆盖 + merge 兜底）

### 3.1 可覆盖范围（最小集 + 高级令牌）

自定义主题 = **选一个内置预设做底（base）+ 覆盖项（overrides）**。可覆盖：

| 覆盖项 | 类型 | 约束 | 说明 |
|---|---|---|---|
| `accentHue` | number | 0–360（越界取模） | 强调色相，派生 primary/ring/sidebar-primary |
| `surfaceHue` | number | 0–360（越界取模） | 表面色相，派生 background/card/sidebar 的 hue |
| `radius` | string(rem) | 0.25–1.5rem（clamp） | 圆角基准 |
| `density` | enum | `comfortable`/`compact`/`spacious` | 驱动 card-pad/grid-gap |
| `mode` | enum | `light`/`dark` | chrome 基 + 选择浅/深派生 |
| `tokens` | map | 白名单语义令牌 → 合法颜色串 | 高级：逐令牌覆盖（可选） |

- `tokens` 白名单 = §2 令牌词表（不含布局令牌）；值必须是合法 `oklch(...)` / `color-mix(...)` / 十六进制，
  **拒绝** `url(...)`、`expression(...)`、任意非颜色字符串（防注入/防脏值）。

#### 3.1.1 派生规则（可机械实现，T6.3 照单 coding）

**① accentHue → 强调族。** `--accent-l` / `--accent-c` **定义为 base 预设 `--primary` 的 L/C**（hue 替换、L/C 保留）。
派生令牌全集（显式点名）：`--primary`、`--ring`、`--sidebar-primary`、`--sidebar-ring`，四者同值
`oklch(var(--accent-l) var(--accent-c) var(--accent-hue))`。对应前景 `--primary-foreground` /
`--sidebar-primary-foreground` 不随 hue 变（保持 base 的墨色/浅色，见③对比度约束）。
**`--chart-1` 不随 accentHue 动**（图表色板独立 authored，显式声明）。

**② surfaceHue → 表面族（精确清单）。** 作用令牌 = `--background`、`--card`、`--popover`、`--secondary`、
`--muted`、`--accent`、`--border`、`--input`、`--sidebar`、`--sidebar-accent`、`--sidebar-border`（11 个）。
每个 = `oklch(L C surfaceHue)`，L/C 取③的 mode 表（未跨 mode 时取 base 该令牌 L/C）。
**foreground 族不随 surfaceHue 动**（`--foreground`/`--card-foreground`/`--popover-foreground`/
`--secondary-foreground`/`--muted-foreground`/`--accent-foreground`/`--sidebar-foreground`/
`--sidebar-accent-foreground` 保持 base hue）——文本色相稳定是可读性锚，表面旋转只改氛围。
语义动作色（favorite/love/add/restore）**既不随 accentHue 也不随 surfaceHue**（语义固定），仅 `tokens` 可显式覆盖。

**③ 跨 base mode 派生（mode × 表面令牌 L/C 常量表）。** 任意 base+mode 组合可派生：表面族与 foreground 族的
L/C 由下表按 mode 取（从三预设表面值归纳统一），hue 按②（表面=surfaceHue 或 base hue；foreground=base hue）。
**accent 族 L/C 仍取 base primary**（①），不随 mode 变；其前景墨色/浅色按 mode 取③表 foreground 档以保证 ≥4.5。

| 令牌 | light L/C | dark L/C |
|---|---|---|
| `background` | 0.985 / 0.006 | 0.17 / 0.02 |
| `card` | 1 / 0 | 0.22 / 0.02 |
| `popover` | 1 / 0 | 0.24 / 0.02 |
| `secondary` | 0.96 / 0.015 | 0.27 / 0.02 |
| `muted` | 0.96 / 0.012 | 0.27 / 0.02 |
| `accent` | 0.94 / 0.04 | 0.30 / 0.03 |
| `border` / `sidebar-border` | 0.92 / 0.015 | 1 / 0 @10% |
| `input` | 0.92 / 0.015 | 1 / 0 @15% |
| `sidebar` | 0.97 / 0.012 | 0.20 / 0.02 |
| `sidebar-accent` | 0.94 / 0.035 | 0.28 / 0.025 |
| `foreground` / `card-foreground` / `popover-foreground` | 0.25 / 0.02 | 0.95 / 0.01 |
| `secondary-foreground` | 0.35 / 0.03 | 0.92 / 0.01 |
| `muted-foreground` | 0.52 / 0.03 | 0.70 / 0.02 |
| `accent-foreground` / `sidebar-accent-foreground` | 0.35 / 0.05 | 0.95 / 0.01 |
| `sidebar-foreground` | 0.30 / 0.02 | 0.92 / 0.01 |
| `primary-foreground` / `sidebar-primary-foreground`（墨） | 0.15 / 0.03 | 0.20 / 0.03 |
| `love-foreground` / `add-foreground`（墨） | 0.20 / 0.04 | 0.20 / 0.04 |

> 表为归纳常量（light 锚暖光、dark 锚夜航）；stream 预设的微小 L/C 差异为其 authored 值，自定义派生统一用本表。
>
> **对比度 guard（确定性算法，照此实现）**：派生 accent 族后自检 primary-foreground/primary 对比度
> （前景=该 mode 的深墨常量：light 0.15 / dark 0.2）。若 <4.5：将 primary 的 L 以 +0.01 步长上调
> （深墨前景下 L 越高对比越大），直至 ≥4.5，上限 L=0.85；到上限仍 <4.5 则整体回退 base 预设的 primary 对（安全兜底）。
> ring/sidebar-primary/sidebar-ring 随调整后的 primary 同步。算法单调、有界、必终止。
>
> **实测触发例**：warm base + mode=dark，primary L0.59 对深墨 0.2 对比=4.26（<4.5）；+0.01→L0.60=4.44（仍 <4.5）；
> +0.01→**L0.61=4.62（≥4.5，停止）**。故该组合派生 primary L=0.61（对比 4.62），ring/sidebar-primary/sidebar-ring 同步 0.61。
> （实算见 `phases/evidence/m6/t6.2/color-audit-v2.txt` 网格。）

**④ density → 布局数值表。** light/dark **同值**（密度与明暗正交，显式声明）：

| density | `--card-pad` | `--grid-gap` | `--card-min` |
|---|---|---|---|
| compact | 0.5rem | 0.5rem | 10rem |
| comfortable | 0.5rem | 0.75rem | 11rem |
| spacious | 0.75rem | 1rem | 13rem |

> 预设取 §2.4 authored 值（night card-pad 0.5rem / stream 0.75rem 等，与已批准 mockup 一致）；
> density 数值表仅 governs 自定义主题的 density 覆盖。stream 的时间轴行 `--card-min:100%` 为布局形态特例（行满列宽，见 §2.4）。

### 3.2 JSON 形态（导入/导出同构）

```json
{
  "schemaVersion": 1,
  "id": "custom-sunset",
  "name": "我的落日",
  "base": "warm",
  "overrides": {
    "mode": "light",
    "accentHue": 30,
    "surfaceHue": 60,
    "radius": "0.75rem",
    "density": "comfortable",
    "tokens": { "--favorite": "oklch(0.82 0.17 90)" }
  }
}
```

### 3.3 merge 补缺兜底（jellyfin / photoprism 思想）

- 解析顺序：**预设完整令牌表 → 覆盖项派生 → `tokens` 逐令牌覆盖**。后者覆盖前者。
- **缺字段永远回退预设**：自定义只写部分覆盖，其余字段从 base 预设补齐，绝不出现 undefined 令牌
  （jellyfin `theme.ts:59-62`「后加的颜色永远可用」/ photoprism `themes.js:947-1003` merge，思想，T6.1 §2.3/2.4）。
- 这保证**向前兼容**：未来新增令牌，旧自定义主题自动从预设拿到新令牌，不崩。

### 3.4 非法输入兜底（不崩溃，P0）

| 输入 | 行为 |
|---|---|
| 损坏 JSON / 非对象 | 忽略该自定义，回退默认预设（warm），`console.warn`，UI 不崩 |
| 缺 `base` / base 非法 | 回退 `warm` |
| 缺 `overrides` | 视为空覆盖 = 纯预设 |
| `accentHue`/`surfaceHue` 越界/非数 | 取模 360 / 丢弃该项回退预设 hue |
| `radius` 越界/非法 | clamp 到 [0.25,1.5]rem / 回退预设 |
| `density`/`mode` 非法枚举 | 回退 `comfortable` / base 的 mode |
| `tokens` 值非法颜色 | **丢弃该令牌**，回退预设该令牌（不影响其余） |
| `schemaVersion` 不支持 | 尝试按 v1 读；失败则回退预设并提示 |

原则：**任何单点脏值只影响该点，整体永远落到一个可用主题**；持久化失败不回滚 UI（沿用 theme.ts 语义）。

---

## 4. 持久化 / 迁移 / boot（保留旧管线语义）

### 4.1 键设计

| 键 | 值域 | 说明 |
|---|---|---|
| `ui.theme`（**沿用现键**） | `system`/`warm`/`night`/`stream`/`custom:<id>`；**兼容旧值** `light`/`dark` | 主题偏好，单一事实来源 |
| `ui.theme.custom` | JSON：`{ [id]: CustomTheme }` | 自定义主题定义集 |
| `ui.reduceMotion` | `system`/`on`/`off`（默认 system） | 动效 kill 通道 B（design-language §4.2） |

### 4.2 旧值兼容 + 迁移策略（成文）

- **读时映射（非破坏）**：`light → warm`，`dark → night`，`system → system`。旧值永远可读，无需用户干预。
- **system 解析**：OS 浅 → warm，OS 深 → night（两个模式锚定预设）。stream 是显式布局选择，不被 system 自动选中。
- **写时**：用户显式选择后写新值域；`light/dark` 旧值仍可被旧版本读取（降级安全）。
  可选双写过渡：写新键同时保留旧键映射一个版本周期，供回滚；默认读时映射已足够，双写为可选加固。
- **自定义引用**：`custom:<id>` 指向 `ui.theme.custom[id]`；若 id 缺失/损坏 → 回退 base 或 warm（§3.4）。

### 4.3 chrome 同步（沿用 sync_window_theme）

- 现有 IPC `sync_window_theme` 接受 `light/dark/system`（`src/theme.ts:63-70`）。
- 预设/自定义解析出 `mode`（light/dark）后，**以 mode 作为 chrome 偏好**传入；`system` 偏好原样传 `system`。
- 语义不变：标题栏与内容同主题同呼吸；chrome 同步失败**静默告警不回滚**（error-silent by contract）。
- **登录窗口直读路径（M6-001 补注，T6.3a/DR-4）**：`login_window_theme`（`src-tauri/src/ui/window_theme.rs`）在登录窗
  builder 处**直读原始 `ui.theme` 行**——External URL 登录页不跑 app JS boot，无 `sync_window_theme` 纠正，故其解析器
  `resolve_persisted_theme` 必须覆盖 §4.1 全值域：旧值 `light`/`dark`/`system` 语义不变；`warm`/`stream`→Light、
  `night`→Dark；`custom:<id>` 读 `ui.theme.custom` 定义集按 id 取定义、取 `overrides.mode`（light/dark），缺 mode 回退
  base 预设 mode（warm/stream→light、night→dark）；定义缺失/JSON 损坏/mode 非法/base 缺失或非法 → 跟随 OS +
  `tracing::warn`（优雅降级，登录永不阻塞）。`sync_window_theme` 的 IPC 严格值域（解析后 mode，unknown→Err）**保留不动**——
  两条路径契约有意不对称：IPC 收解析后的 mode，登录 builder 收原始持久化行。

### 4.4 boot 预应用防闪烁（沿用 applyPersistedTheme 管线）

- 保留「首次 React 渲染前应用」语义（`src/theme.ts:85-99`，观察）。扩展为：
  1. 读 `ui.theme`（+ 旧值映射）与 `ui.theme.custom`；
  2. 解析 preset/mode/overrides，**在首帧前**写 `<html>` 的 `data-theme`、`.dark` class、
     自定义 CSS 变量（内联 style）与 `data-reduced-motion`；
  3. 再 `sync_window_theme`。
- 读取失败 → 保持默认（system→warm/night），不闪错主题、不崩。
- **持久化失败不回滚 UI**：切换即时生效（class/变量同步写），设置写入异步后置，失败仅告警（沿用现状）。

---

## 5. 主题选择 UI（设置页，T6.3）

- 三内置预设 + system 跟随 + 自定义列表；每项**预览缩略**（小色板/小布局示意）。
- 自定义编辑器：base 选择 + accentHue/surfaceHue 滑块 + radius/density/mode + 高级 tokens（可选）。
- JSON 导入/导出（§3.2 形态）；导入走 §3.4 兜底。
- 全部文案 i18n（zh+en）；预览缩略用纯 CSS/令牌，不引外部图。
- 设置页 mockup 见 `design/mockups/settings-themes.html`。

---

*规格完。实现归 T6.3；布局差异落地归 T6.5；「为什么」见 docs/explanation/design-language.md。*
