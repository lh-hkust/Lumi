# 拾光 · 图标重设计决策（M6）

> 规格权威（T6.4 图标资产落地依据）。资产：`design/assets/icons/lumi-*.svg`（全彩 master）+
> `marks/lumi-*-mark.svg`（单色 currentColor）+ `preview.html`（16/32/128 多尺寸预览）。
> 渲染证据：`phases/evidence/m6/t6.2/icons-preview.png`、`icon-16-jar.png`、`icon-16-catch.png`。

---

## 1. 问题（现状，观察）

现图标 = 暖橙→暖金渐变圆角方块 + **白色 X 形 mark**（`src-tauri/icons/128x128.png`；
本任务读图复核 + T6.1 modlens 读图一致）：用户原话「像一把叉，像是表示程序出故障」。
X 在桌面语境 = 关闭/错误/失败，与「回忆管理助手」的正向情绪**直接冲突**。

**保留**：暖橙→暖金对角渐变（实测 `#f87716 → #fbba22`，color-audit.txt）+ 圆角方块底（Mac 图标形制）。
**替换**：仅白色 mark。

## 2. 候选（≥3，自绘 SVG；本机无 HyperFrame，用户允许自绘）

| 候选 | 文件 | 图形 | 叙事 | 16px 表现（截图复核） |
|---|---|---|---|---|
| **A 萤光罐（推荐）** | `lumi-jar.svg` | 罐盖+罐体白色剪影，罐内三粒萤光（镂空透出渐变） | 「把散落的喜欢，收进一罐光里」——收藏器的情绪直译 | 罐体轮廓（盖+圆腹）清晰可辨；光点并融但容器形不失 |
| B 接住的光点 | `lumi-catch.svg` | 上扬弧光 + 坠落光点 + 渐隐轨迹 | 「拾」的动作本身：伸手接住一束光 | 四候选中最简，16px 弧+点仍清楚 |
| C 棱镜书签 | `lumi-prism.svg` | 书签剪影内嵌棱镜三角（镂空） | 收藏（书签）+ 光的折射（棱镜） | 书签轮廓可辨；三角细节 16px 并融 |
| D 光轨入匣 | `lumi-trail.svg` | 光轨弧线落进开口匣子 | 归档的轨迹：光流进匣 | 匣体可辨；弧线 16px 偏细（弱点） |

共同约束：无 X/叉/故障暗示；白色 mark 在暖渐变上对比充足；圆角方块底 rx=28/128（≈22%，Mac 形制）。

## 3. 推荐：候选 A 萤光罐（lumi-jar）

理由（对应任务三准则）：
1. **情绪契合「拾光」**：罐 = 容器 = 收藏库；萤光 = 被收进的喜欢/回忆。一个图形讲完产品定位
   （「把散落在各平台的喜欢，收进自己的回忆里」），四候选中叙事最完整。
2. **无 X/叉/故障误读**：闭合容器剪影，语义单向（收集/保存），无任何关闭/错误暗示。
3. **小尺寸可辨识**：16px 下「盖+圆腹」的罐形轮廓仍独特（截图 icon-16-jar.png 复核）；
   与常见工具类图标（齿轮/箭头/叉）零混淆。三粒萤光在 ≥32px 清晰，16px 并融为罐内光斑——可接受降级。
4. **品牌延续**：渐变与圆角底原样保留，老用户认得出「还是那个暖色方块」，只是 mark 从故障变成了收藏。

**次选 B（接住的光点）**：若 Lead/用户更重 16px 极限简洁，B 是形状最少的稳妥选择；
其「微笑弧」气质同样正向。C/D 保留为备选资产，不推荐首发（C 细节偏多、D 细线小尺寸弱）。

**T6.4 落地注意**：
- 全套位图由 master SVG 栅格化（`pnpm tauri icon` 或等效 Node 脚本，禁 Python/sidecar）；
  16/32px 档建议用**简化档**（罐内光点减至 2 粒或并为一粒光斑）——master 保持三粒，小尺寸档由生成脚本处理。
- 托盘图标随 icon.png 生效验证；旧/新对比截图归档。
- **内联多实例须唯一 mask id**（React `useId`）：marks/jar 用 `<mask id>`，同文档多实例内联时固定 id 会冲突；
  T6.4 组件化时以 useId 生成唯一 id（mockup 已用 bm-*/eg-*/pm-* 唯一 id 规避）。

## 4. BrandLogo 图标学（currentColor 可达）

- **应用图标**（桌面/托盘/安装包）：全彩渐变 master（本文件 §2）。
- **应用内 BrandLogo**（侧栏顶部，T6.4 组件/T6.5 接线）：单色 mark，`fill="currentColor"` 内联 SVG
  或 CSS mask + `bg-current`（motrix `motrix-logo.tsx:3-24` 技法，MIT 可参考，留署名）。
  资产 = `marks/lumi-jar-mark.svg`（推荐 mark 的单色版）。
- 禁 `<img src="*.svg">` 承载 BrandLogo（currentColor 不可达）。
- 尺寸：随字号 `1em–1.25em`，`shrink-0` + `min-width:1em` 防挤压（elk 思想）；
  侧栏收拢态（夜航 4rem）仅显示 mark，不显示字标。

## 5. 许可

四个候选**全部自绘**（无第三方素材）；渐变取自自家现图标实测色值；形制思想（圆角方块/单色 mask）
来自 MIT 参照的公开技法。**无 AGPL/GPL 素材、无 Apple 专有资产、无 NOASSERTION 资产**（T6.1 §3 审计结论）。
署名清单见 docs/explanation/design-language.md 合规节。

## 6. M7 小尺寸简化档（T7.2，DR-2 闭环）

§3「16/32px 建议简化档」已落地。资产与分档：

- **简化档**：`design/assets/icons/lumi-jar-small.svg`（全彩）+ `marks/lumi-jar-mark-small.svg`（currentColor，BrandLogo 小尺寸可选）。
  与 master 唯一差异：三粒萤光 → **单粒居中光斑**（circle 64,73 r9 = 罐体几何中心；16px 下直径 2.25px，
  master 三粒各 ≤1.25px 并融为噪）。罐形/渐变 `#f87716→#fbba22`/圆角底 rx=28/罐白 `#fffdf8` 逐字保留。
- **分档阈值**：≤32px 用简化档（icon.ico 16/24/32 条目、`32x32.png`、`Square30x30Logo.png`）；
  ≥44px 用完整 master（ico 48/64/256 及其余 PNG，字节保持）。icon.icns 暂未分档（见证据 U1）。
- **复现管线**：`rasterize-lumi-jar-small.html?s=N` 原生尺寸渲染 → ego CDP PNG →
  `assemble-ico.mjs` 分档组装（tauri icon 单输入不分档）。命令/脚本/对照截图/逐尺寸像素核对：
  `phases/evidence/m7/t7.2/report.md`（对照图 `icon-compare-small-vs-master.png`：16/24/32 辨识度 ≥ 单 master）。
- master 三粒萤光语义不变（≥48px 与品牌全彩场景）；简化档仅小尺寸专用，不替代 master。

---

*决策完。预览与截图为证据；最终定稿权在 Lead/用户（可在 A/B 间改选，资产均已备好）。*