# 决策归档

> 立项期的调研、选型、命名对比等一次性材料**不进 `docs/`**，归档到外部知识库。
> 本文件记录决策索引与结论去向，供后续查阅。
>
> **取代关系**：外部 `lumicatch-project/` 的旧 PRD v1.0 与 requirements/ 目录是立项期草稿（其中 Python sidecar 方案已被推翻），已被本仓库的规格体系取代（`docs/product/` + `docs/domain/` + `docs/interaction/` + `docs/phases/`）。外部材料仅作历史查阅，不得作为开发依据。

## 决策索引

| 决策 | 结论 | 外部材料位置 |
|------|------|------------|
| 项目命名 | 拾光 / LumiCatch（轻盈拾取，流光归仓） | `D:\Onebox\AI-Builder\lumicatch-project\项目命名与设计理念.md` |
| 技术选型 | Tauri v2 + 纯 Rust 单进程（非 GPUI/Electron/Python sidecar） | `D:\Onebox\AI-Builder\lumicatch-project\技术选型调研报告.md` |
| 仓库策略 | 新建仓库，签名算法 Rust 原生重写（参考 jiji262/douyin-downloader, MIT） | `D:\Onebox\AI-Builder\lumicatch-project\requirements\03-技术架构.md` |
| 需求文档 | 分层系列文件，6 阶段交付 | `D:\Onebox\AI-Builder\lumicatch-project\requirements\`（**已被仓库内规格体系取代**：`docs/product/`、`docs/domain/`、`docs/interaction/`、`docs/phases/`） |

## 关键结论摘要

### 命名决策

- 中文名：拾光（谐音"时光"，意为"拾取光阴"）
- 英文名：LumiCatch（Lumi=光 + Catch=拾取，发音顺口，中英双名意境统一）
- 理念口号：轻盈拾取，流光归仓

### 技术选型决策

- **框架**：Tauri v2（系统托盘/安装器/i18n/自动更新四项硬需求全部内置）
- **语言**：纯 Rust（无 Python sidecar，安装包 <15MB，内存 <80MB）
- **签名引擎**：参考 jiji262/douyin-downloader (MIT) 的 Python 实现，用 Rust 原生重写
- **盐值外部化**：签名盐值从 `sign_config.toml` 加载，换盐改配置无需重新编译
- **Cookie 获取**：Tauri WebView 替代 Playwright，零额外依赖
- **不选 GPUI**：缺少系统托盘/安装器/i18n 内置支持；性能优势在收藏器场景不明显
- **不选 Python sidecar**：架构复杂度高（IPC/端口/Token），安装包大 25MB

### 差异化方向

- **多账号管理**：9 个竞品均不支持，核心差异化机会
- **定时增量下载**：行业空白，固定频率 + 闲时自动调度

### 合规边界

- 只下载公开内容，不碰付费/DRM 加密内容
- 不绕过平台反爬风控
- downkyi（24.3k Star）因 B 站律师函关停是前车之鉴

## 外部知识库位置

```
D:\Onebox\AI-Builder\lumicatch-project\
├── 项目命名与设计理念.md
├── 技术选型调研报告.md
└── requirements\
    ├── 00-索引.md
    ├── 01-产品概述.md
    ├── 02-用户画像与场景.md
    ├── 03-技术架构.md
    ├── 04-功能需求总览.md
    ├── 05-数据模型.md
    ├── 06-非功能需求.md
    ├── phases\
    │   ├── phase-0-基础设施.md
    │   ├── phase-1-核心下载引擎.md
    │   ├── phase-2-批量与增量.md
    │   ├── phase-3-高级功能.md
    │   ├── phase-4-产品化.md
    │   └── phase-5-平台扩展.md
    ├── appendix\
    │   ├── A-术语表.md
    │   ├── B-参考项目与竞品.md
    │   ├── C-公共功能经验.md
    │   ├── D-开发与交付规范.md
    │   └── E-合规与风险.md
    └── templates\
        └── coding-agent-handoff.md
```
