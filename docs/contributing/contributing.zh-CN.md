# 拾光贡献指南

> 本规范供人类开发者和 AI Agent 共同遵守。AI Agent 还应先阅读 [AGENTS.md](../../AGENTS.md)。

---

## 目录

1. [如何贡献](#如何贡献)
2. [开发环境搭建](#开发环境搭建)
3. [仓库结构](#仓库结构)
4. [分支管理规范](#分支管理规范)
5. [提交规范](#提交规范)
6. [代码规范](#代码规范)
7. [提交前检查](#提交前检查)
8. [Pull Request 流程](#pull-request-流程)
9. [文档规范](#文档规范)
10. [AI Agent 协作规范](#ai-agent-协作规范)
11. [测试规范](#测试规范)
12. [审查方法论](#审查方法论)

---

## 如何贡献

### 报告问题

- 通过 Issue 提交问题报告
- 标题用简短的中文或英文描述问题
- 正文包含：复现步骤、预期行为、实际行为、环境信息（OS、版本）

### 提交功能

- 先在 Issue 中讨论功能需求，获得维护者认可后再开发
- 一个 PR 只解决一个功能或问题
- 新功能必须附带测试

### 代码审查

- 所有 PR 至少需要 1 位维护者审查通过
- 审查者关注：功能正确性、代码风格、测试覆盖、文档完整性
- 审查方法论见 [缺陷审查方法论](../explanation/audit-methodology.md)

---

## 开发环境搭建

### 前置依赖

| 依赖 | 版本要求 | 用途 |
|------|----------|------|
| Rust | stable (1.75+) | 后端核心引擎 |
| Node.js | 18+ | 前端构建 |
| pnpm | 9+ | 前端依赖管理 |
| Git | 2.20+ | 版本控制 |

### 初始化

```bash
git clone <repo-url>
cd Lumi
pnpm install
./scripts/dev.sh
```

---

## 仓库结构

| 路径 | 说明 |
|------|------|
| `src-tauri/` | Tauri Rust 后端（核心引擎、签名、存储、平台插件） |
| `src/` | React 前端 |
| `docs/` | Diátaxis 文档 |
| `sign_config.toml` | 签名盐值与平台参数配置（外部化，换盐改这里） |
| `scripts/` | 封装脚本（check/dev/build） |

详细的 `src-tauri/` 目录规划见 [架构总览](../explanation/architecture.md)。

---

## 分支管理规范

### 分支模型

| 分支前缀 | 用途 | 命名规则 | 示例 |
|----------|------|----------|------|
| `main` | 生产分支 | — | `main` |
| `feature/` | 新功能 | `feature/<kebab-case-desc>` | `feature/sign-engine` |
| `fix/` | Bug 修复 | `fix/<kebab-case-desc>` | `fix/cookie-validation` |
| `docs/` | 文档 | `docs/<kebab-case-desc>` | `docs/architecture` |
| `refactor/` | 重构 | `refactor/<kebab-case-desc>` | `refactor/queue-manager` |
| `chore/` | 杂项 | `chore/<kebab-case-desc>` | `chore/update-deps` |

### 规则

1. **所有变更通过 PR 合入 `main`**，禁止直接推送
2. **使用 Squash Merge**，保持 `main` 历史线性
3. 分支命名使用 **kebab-case**
4. **Worktree** 在 `.worktrees/` 目录下，名称不带日期时间
5. 合并前 `fetch` 远程更新，将 `main` 内容 merge/rebase 到特性分支
6. 合并后检查全部成果，无遗漏在临时分支

---

## 提交规范

### Commit Message 格式

采用 [Conventional Commits](https://www.conventionalcommits.org/) 规范：

```
<type>(<scope>): <subject>

<body>（可选）

<footer>（可选）
```

### 语言：英文

提交信息使用英文。文档和 PR 描述使用中文。

### Type 清单

| Type | 说明 | 示例 |
|------|------|------|
| `feat` | 新功能 | `feat(douyin): add video download` |
| `fix` | Bug 修复 | `fix(sign): resolve websign salt mismatch` |
| `docs` | 文档 | `docs(explanation): add architecture overview` |
| `style` | 代码格式 | `style(core): format queue_manager` |
| `refactor` | 重构 | `refactor(storage): extract manifest writer` |
| `perf` | 性能优化 | `perf(download): optimize chunk size` |
| `test` | 测试 | `test(sign): add xbogus parity tests` |
| `build` | 构建系统 | `build(deps): bump tauri to 2.1` |
| `ci` | CI 配置 | `ci: add windows build matrix` |
| `chore` | 杂项 | `chore: update .gitignore` |
| `revert` | 回滚 | `revert: feat(douyin): add video download` |

### Scope 清单

| Scope | 范围 |
|-------|------|
| `core` | 核心引擎（调度、队列、限速、重试） |
| `sign` | 签名引擎 |
| `douyin` | 抖音平台插件 |
| `tiktok` | TikTok 平台插件 |
| `wechat` | 视频号平台插件 |
| `storage` | SQLite / Manifest / 文件管理 |
| `account` | 账号管理 |
| `ui` | 前端 UI |
| `docs` | 文档 |
| `config` | 配置文件 |
| `tray` | 系统托盘 |
| `i18n` | 多语言 |
| `build` | 构建与打包 |

### 书写规则

- **subject**：祈使语气，首字母小写，不超过 72 字符，不加句号
- **body**：解释"为什么"而非"做了什么"，每行不超过 72 字符
- **一个提交只做一件事**（atomic commit）
- **禁止 CJK 字符**出现在 type、scope、subject 中

---

## 代码规范

### Rust

| 规则 | 说明 |
|------|------|
| 异步运行时 | tokio，所有 I/O 用 async |
| 错误处理 | `Result<T, E>`，不 panic（除非不可恢复） |
| 日志 | `tracing` crate，不用 `println!` |
| 并发控制 | tokio `Semaphore`（支持运行时 `add_permits` 动态调整） |
| HTTP | `reqwest`（async） |
| 文件 I/O | `tokio::fs`（async） |
| 日志脱敏 | Cookie/Token 走 `redact` 过滤 |
| Clippy | 零告警（`-D warnings`） |
| 格式化 | `cargo fmt` |

### TypeScript / React

| 规则 | 说明 |
|------|------|
| 组件 | 函数组件 + Hooks |
| 样式 | shadcn/ui + TailwindCSS，禁止手写 CSS |
| 设计令牌 | 引用语义化令牌，不硬编码颜色值 |
| 状态管理 | Zustand |
| 国际化 | 所有 UI 文本走 i18next 翻译键 |
| 类型 | 严格 TypeScript，不用 `any` |

### 通用规则

- 不提交注释掉的代码、调试语句、secrets
- 文件 UTF-8 编码，末尾保留空行

---

## 提交前检查

### 一键检查

```bash
./scripts/check.sh
```

脚本按顺序执行：`cargo fmt --check` → `cargo clippy -- -D warnings` → `cargo test` → `pnpm test`（如涉及前端）→ `pnpm tauri build`（如涉及架构变更）。

### 暂存规则

```bash
# 正确：暂存特定文件
git add src-tauri/src/platform/douyin/sign/websign.rs

# 禁止：暂存所有文件
git add .
git add -A
```

---

## Pull Request 流程

### 提交 PR

1. 从 `main` 创建分支，开发并提交
2. 运行 `./scripts/check.sh` 确保通过
3. 推送到远程，创建 PR，目标分支为 `main`
4. **PR 标题**遵循 Conventional Commits 格式（英文）
5. **PR 描述**使用中文，包含：变更摘要、变更类型、测试方式、关联 Issue

### PR 审查与合并

| 条件 | 要求 |
|------|------|
| 审查者 | 至少 1 位维护者批准 |
| 检查 | `./scripts/check.sh` 全部通过 |
| 合并方式 | Squash Merge |
| 合并后 | 自动删除源分支 |

---

## 文档规范

### 语言

| 内容类型 | 语言 |
|----------|------|
| 项目文档 | 中文（主） |
| 代码注释 | 英文 |
| Commit Message | 英文 |
| PR 描述 | 中文 |

### Diátaxis 框架

| 类型 | 用途 | 目录 |
|------|------|------|
| Tutorials | 手把手教程 | `docs/tutorials/` |
| How-to Guides | 操作指南 | `docs/how-to-guides/` |
| Reference | 技术参考 | `docs/reference/` |
| Explanation | 原理与决策 | `docs/explanation/` |

过程性文档（代码审查报告、缺陷报告）不进 `docs/`，归档到外部知识库。`docs/` 只保留规划、决策、方法论相关的内容。

---

## AI Agent 协作规范

> 以下规范针对 AI Agent，人类开发者了解即可。

### 允许

- 创建分支、提交代码、创建 PR
- 生成的代码必须通过 `./scripts/check.sh`

### 禁止

| 禁止行为 | 原因 |
|----------|------|
| 直接推送 `main` | 所有变更必须走 PR |
| `git push --force` | 除非用户明确要求 |
| `git add .` / `git add -A` | 必须暂存特定文件，避免误提交临时文件和构建产物 |
| 提交 secrets | `.env`、密钥、token |
| 修改 git config | 禁止更改用户名/邮箱配置 |
| 跳过 hooks | 禁止 `--no-verify` |
| 引入 Python 依赖 | 纯 Rust 架构 |
| 硬编码签名盐值 | 从 `sign_config.toml` 加载 |

---

## 测试规范

| 类型 | 方法 |
|------|------|
| 单元测试 | `cargo test` + React 组件测试 |
| 集成测试 API | subagent 基于 API |
| 集成测试 UI | subagent 基于浏览器操作页面（用 `localhost`） |
| 回归测试 | 新功能 + 已有功能回归 |
| 签名一致性 | Rust 输出与 Python 原版逐字节对比 |
| 视觉验证 | 生成 → 渲染 → 截图 → 分析 → 修正 |

---

## 审查方法论

审查方法论详见 [缺陷审查方法论](../explanation/audit-methodology.md)。

核心要点：
- 至少两个独立 subagent 从不同维度审查
- P0-P3 分级
- 视觉验证闭环不可省略
- 2 轮集成测试（API + 浏览器 UI）
