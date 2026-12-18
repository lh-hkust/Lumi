# design/ · 拾光 M6 设计定稿包

> **本目录是设计制品，不进 Vite 构建**（`vite.config.ts` 入口仅 `index.html`，无 `build.rollupOptions.input` 覆盖）。
> mockup 为独立 HTML，直接以 `file://` 打开即可渲染；文案不含 fixture/mock/样例字样。
> 本目录是 T6.3/T6.4/T6.5 的**规格权威**；「为什么」见 `docs/explanation/design-language.md`。

## 目录

```
design/
├── spec/                     规格（实现取值与契约）
│   ├── design-language.md    设计语言：色彩/字体/字号/间距/圆角/阴影/动效/图标学/性能预算
│   ├── themes.md             三内置主题完整 oklch 令牌表 + 布局差异 + 自定义 schema + 持久化/迁移/boot
│   ├── icons.md              图标重设计决策 + 推荐 + BrandLogo currentColor 规范
│   └── multiplatform.md      多端演进策略（PC→手机/平板/TV，成文不实现）
├── assets/icons/             自绘图标资产
│   ├── lumi-jar.svg          候选 A 萤光罐（推荐）全彩 master
│   ├── lumi-catch.svg        候选 B 接住的光点
│   ├── lumi-prism.svg        候选 C 棱镜书签
│   ├── lumi-trail.svg        候选 D 光轨入匣
│   ├── marks/*.svg           各候选单色 mark（fill=currentColor，BrandLogo 用）
│   └── preview.html          16/32/128 多尺寸预览 + 现状对照 + currentColor 演示
└── mockups/                  关键界面 HTML mockup（独立，不进构建）
    ├── tokens.css            三主题令牌的可渲染参照 + 基础组件样式
    ├── library-warm-{empty,normal,hostile}.html     暖光 × 空/正常/敌意
    ├── library-night-{empty,normal,hostile}.html    夜航 × 空/正常/敌意
    ├── library-stream-normal.html                   流式时间轴（第三布局形态）
    └── settings-themes.html                         设置页主题选择 + 自定义编辑器
```

## 查看方式

- 图标预览：浏览器打开 `assets/icons/preview.html`。
- mockup：浏览器打开任一 `mockups/*.html`（相对引用 `tokens.css`）。
- 渲染截图已归档：`phases/evidence/m6/t6.2/`（仓库外，不入库）。

## 红线提示

- 本目录的 CSS 是**设计制品**（mockup/预览），不受「src 禁手写 CSS」约束；**应用实现（src/）仍须走令牌层与 App* 原语**。
- mockup 文案为真实感中文（回忆助手语气），占位封面用 CSS 渐变/自绘 SVG，无 fixture/mock/样例字样。
- 图标全部自绘；渐变取自自家现图标实测色值；无 AGPL/GPL/专有/NOASSERTION 素材。