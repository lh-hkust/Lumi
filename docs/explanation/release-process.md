# 版本管理与发布流程

**语义化版本 + 三清单同步 + 发布前 DoD 清单 + 制品命名规范 + 自主发布治理（触发判据 / 发布阶梯 / 中止与回退）。**

## 语义化版本

遵循 [SemVer](https://semver.org/) 规范：`MAJOR.MINOR.PATCH`

| 版本变更 | 触发条件 | 示例 |
|---------|---------|------|
| MAJOR | 不兼容的 API 变更 | 1.0.0 → 2.0.0 |
| MINOR | 向下兼容的新功能 | 1.0.0 → 1.1.0 |
| PATCH | 向下兼容的 Bug 修复 | 1.0.0 → 1.0.1 |

## 版本号同步

版本号在以下三个清单中必须一致，发布前统一更新（bump 提交同时包含随版本号再生成的 `Cargo.lock`）：

| 文件 | 字段 |
|------|------|
| `src-tauri/Cargo.toml` | `version` |
| `src-tauri/tauri.conf.json` | `version` |
| `package.json` | `version` |

构建与门禁脚本不在别处存储版本号：`scripts/build.sh` / `scripts/build.ps1` 在打包后从 `package.json` 读取版本（`node -p "require('./package.json').version"` / PowerShell `ConvertFrom-Json`——派生而非存储），用于制品命名核对与门禁；`scripts/test-installer.ps1` 按 `LumiCatch_*_x64-setup.exe` 文件名发现安装包，同样不存版本变量。因此真实同步面就是上表三清单——改版本号改三处，随后任一 cargo 命令（`cargo build` / `cargo check`）触发 `Cargo.lock` 的 `lumicatch` 版本条目再生成，与清单同提交。

> 本表早期版本写作「四处同步（含安装脚本版本变量）」——经核对脚本实现，安装/构建脚本不存在存储的版本变量，已按事实修正为三清单。

## Tag 命名

```
v{MAJOR}.{MINOR}.{PATCH}
```

示例：`v0.1.0`、`v1.0.0`、`v1.2.3`

## 发布前检查清单（DoD）

- [ ] `./scripts/check.sh` 全量通过
- [ ] 版本号三清单同步一致（见「版本号同步」）
- [ ] Change Log 已更新（双语）
- [ ] Tag 已打并推送
- [ ] 发布制品已构建且命名规范
- [ ] 文档已刷新（README / Roadmap / Change Log 双语）
- [ ] 阶段包状态字段已随发布同步（仓库外阶段目录 `phases/`：`phases/README.md` 阶段索引行与对应阶段包头部状态字段更新为「已完成 vX.Y.Z」，按 `phases/README.md`「交付节奏」的状态流转规则核对；一次发布覆盖多个阶段时逐阶段核对）
- [ ] 无遗漏在临时分支的代码
- [ ] 自主发布判据与发布阶梯 L1–L6 核对通过，发布证据表已归档（见「自主发布治理」）

## 发布流程

```
1. 确认所有 PR 已合并，main 分支绿色
2. 运行 ./scripts/check.sh 确认全量通过
3. 更新版本号（所有文件同步）
4. 更新 Change Log（双语）
5. 提交版本号变更：chore: bump version to x.y.z
6. 打 Tag：git tag vx.y.z
7. 推送 Tag：git push origin vx.y.z
8. 构建发布制品（NSIS / DMG）
9. 刷新文档（README / Roadmap 双语；并同步阶段包状态字段，见「发布前检查清单（DoD）」）
10. 发布 Release（附制品和 Change Log）
```

> 上列十步是人工视角的发布骨架。自主发布（AI Agent 执行）不推翻它，而是把其中第 2 步与第 8 步展开为有序全序列：判据满足才开始（下文「发布触发判据」），序列逐步留证（「发布阶梯」），任一步失败即中止（「中止与回退」）。

## 自主发布治理（何时发布、如何系统化验证、何时中止）

本章把发布治理固化为 AI Agent 可自主执行的规范。判据必须**可机械核对**（命令、文件、退出码，不依赖口头知识）；**默认不发布，举证责任在发布侧**——「无证据 = 未发布」，与 AGENTS.md 的 Verification evidence 同一律。

### 发布触发判据（三分法）

**应发布（should release）**——以下全部成立时，进入发布阶梯：

1. 阶段包收尾：本阶段包全部任务已合入 `main`（「一个阶段 = 一个版本」的既有节奏，Agent 交付工作流 §6 收尾清单的「版本号同步 + Tag + 构建制品」项）；
2. `CHANGELOG.md` 的 `[Unreleased]` 段非空（有可发布内容）；
3. `main` 上 `./scripts/check.sh` 9/9 全绿。

**可发布（may release）**——维护性 patch，以下全部成立时允许自主裁量发布：

1. 已累积缺陷修复（`[Unreleased]` 的 `Fixed` 段非空）且门禁全绿；
2. 无未决 P0 / P1 缺陷（见下文禁止项）；
3. 变更面仅缺陷修复——SemVer 取 PATCH；一旦含新功能，回到「应发布」节奏按 MINOR 处理；
4. CHANGELOG 双语条目已就绪。

发布侧须为「修复值得立即推送」举证（例如修复了阻断级用户缺陷）并记入证据表；不举证则维持默认不发布。

**禁止发布（must not release）**——以下任一命中即停，不允许进入发布阶梯（已在阶梯中的，按「中止与回退」处理）：

1. 任一门禁红：`./scripts/check.sh` 任一步失败，或发布阶梯任一步失败；
2. 存在未决 P0 或 P1 缺陷（以缺陷跟踪器状态为准；跟踪器不可达时按「未知 = 禁止」处理，除非人工确认并留证据）；
3. T 4.10 发布硬门槛未过（首次正式发布前对 stable 发布是硬前置，三项全部机械可查）：
   - **正式密钥对已生成并配置**：激活正式公钥（`LUMICATCH_ACTIVATION_PUBLIC_KEY` 注入路径就绪——stable 构建缺 production 公钥时 `build.rs` 直接构建失败）与 updater 各通道密钥对（`src-tauri/.secrets/`，见「密钥生成与保管」）；
   - **macOS 与 Linux 设备标识实机验证**（FR-SH-09-H3——实机验证通过且证据归档后方算满足）；
   - **正式构建在不含 `src-tauri/.secrets/` 的干净检出上通过**——即发布阶梯 L2；
4. `[Unreleased]` 段为空（无内容可发）。

> 三分法之外的任何状态（判据无法机械核对、证据缺失、跟踪器不可达且未人工确认）一律归入禁止发布。

### 发布阶梯（L1–L6，有序全序列）

发布前按序执行 L1 → L6，每步绑定具体命令与证据归档。证据一律归档到仓库外的阶段证据目录 `phases/evidence/`（外部体外目录，不进 `docs/`、不进仓库），文件名含版本号与步骤号（如 `v0.6.0-l1-check.log`）。任一步失败即中止——见「中止与回退」。

| 阶梯 | 内容 | 命令 / 脚本 | 证据归档 |
|------|------|------------|---------|
| L1 | 门禁全链 9/9 | `./scripts/check.sh`（Windows 等价 `scripts/check.ps1`）：`cargo fmt --check` / `cargo clippy --all-targets -- -D warnings` / `cargo test` / `cargo build` / `pnpm lint` / `pnpm build` / `pnpm test` / i18n 门禁（`scripts/check-i18n.sh`）/ artifact 门禁（`scripts/check-artifact.sh`） | 完整输出日志（含 9 个步骤的 `ok` 行与总通过行） |
| L2 | 干净检出构建 | 全新 `git clone`（或 `git worktree add`）tag 候选提交 → `pnpm install` → `./scripts/build.sh`（Windows：`scripts/build.ps1`）。全新 `target/` 与 `node_modules/`，不依赖本机缓存；干净检出天然不含 `src-tauri/.secrets/`（gitignore 排除）——构建成功即机械证明「正式构建不依赖入库外秘密」（T 4.10 第三硬门槛的直接落点）。通道参数（`LUMICATCH_RELEASE_CHANNEL` / endpoint / 公钥）为构建期环境变量注入的发布工程动作，不落源码 | 构建日志 + build 脚本打印的制品清单 |
| L3 | 制品三道门禁 | 由 `scripts/build.sh` / `scripts/build.ps1` 在打包后自动执行：① 命名（对照「制品命名规范」表现行版本号；多出的旧版本产物使门禁失败）② 体积 NFR-RES-01（每个制品 < 15 MiB）③ 秘密扫描（bundle 树内无 `.secrets` / `*.seed` 条目） | artifact manifest 与门禁通过行 |
| L4 | 安装器冒烟 | `./scripts/test-installer.sh`（Windows 上代理到 `scripts/test-installer.ps1`；非 Windows 打印 skip 并 exit 0）：静默安装（`/S /D=`）→ 启动（最小 PATH 干净环境 + 真实启动证据）→ 保留数据卸载 → 重装 → `/DELETEDATA` 卸载 → 系统状态净还原，全走查。通过标准：结尾 `done: N passed, 0 failed` 且退出码 0 | 走查输出日志（含每条 PASS 断言与重试记录）。macOS DMG 的安装走查须真实 macOS（T 4.10 前不可执行），发布记录如实写「未执行」 |
| L5 | 版本同步断言 + 更新通道完整性 | ① 三清单一致：`src-tauri/Cargo.toml`、`src-tauri/tauri.conf.json`、`package.json` 的 `version` 三值相等（机械核对：分别读取后比对；`Cargo.lock` 的 `lumicatch` 条目已随 bump 再生成）；② 通道：每个发布制品的 `.sig` 文件存在且 `latest.json` 的 `signature` 字段 = `.sig` 文件全文 base64 一次；`platforms` 键正确（Windows NSIS 为 `windows-x86_64-nsis`）；清单与制品同通道同密钥（「签名与发布制品」既有规则）；endpoint 与通道对应（stable 上线时为真实 endpoint，占位 `.example` 域 = 未上线状态） | 三清单版本读取输出 + `latest.json` ↔ `.sig` 对照记录 |
| L6 | CHANGELOG 双语与 tag 规范核对 | ① CHANGELOG：`## [x.y.z] - YYYY-MM-DD` 版本段存在、条目中英双语齐全、`[Unreleased]` 已清空转入版本段；② tag 名 `v{MAJOR}.{MINOR}.{PATCH}`（「Tag 命名」）与三清单版本一致，bump 提交信息为 `chore: bump version to x.y.z` | 核对记录 |

### 发布证据表

发布动作本身产出验收证据表（Agent 交付工作流 §4 格式：场景 | 验证方式 | 结果），覆盖触发判据核对、L1–L6 各步、tag 与制品清单。**无证据 = 未发布**。模板：

```markdown
## 发布证据 vX.Y.Z

| 场景 | 验证方式 | 结果 |
|------|---------|------|
| 触发判据（应发布 / 可发布） | 三分法逐条核对记录 | ✅ |
| L1 门禁全链 9/9 | ./scripts/check.sh（日志 phases/evidence/…/vX.Y.Z-l1-check.log） | ✅ |
| L2 干净检出构建 | 全新 clone 构建日志 + 制品清单 | ✅ |
| L3 制品三道门禁 | build 脚本门禁输出 | ✅ |
| L4 安装器冒烟 | test-installer 走查日志（N passed, 0 failed） | ✅ |
| L5 版本同步 + 通道完整性 | 三清单读取输出 + latest.json ↔ .sig 对照 | ✅ |
| L6 CHANGELOG 与 tag 核对 | 核对记录 | ✅ |
| tag vX.Y.Z | git rev-parse vX.Y.Z 与三清单版本对照 | ✅ |
```

### 中止与回退

- **任一阶梯失败即中止**。修复后**从失败步重跑全序列**（L1 起完整重跑），不允许「只补跑失败步」——修复动作可能改变上游步骤的通过状态（依赖、lockfile、前端产物都随修复变动），只有完整序列能重新证明整条链。
- **tag 已打未推送**：`git tag -d vX.Y.Z` 删除，修复并全序列重跑后重打；删除动作记入证据。
- **tag 已推送 = 不可回退边界**：禁止 force-push tag（`git push --force origin vX.Y.Z`——已发布引用不可重写）。缺陷走补丁版路径：bump `X.Y.Z+1`，完整阶梯重跑，正常发布；若坏版本已上更新通道，通道规则 = 更新清单滚动到修复版（坏包**不**触发换钥——只有私钥丢失/泄露才走「密钥轮换流程」）。
- **发布后发现缺陷**：登记 Issue + CHANGELOG 记录（AGENTS.md Do-not：仅口头闭环被禁止；CodeHub 不可达时先落离线台账再回迁，见 contributing.zh-CN.md「报告问题」），修复后走补丁版发布流程。
- **通道上线动作停在上线前置未满足时**（见下节）：tag 与制品及既有阶梯证据保留，等待硬门槛满足后从上线动作继续；已完成并归档的阶梯步骤不作废、不重做（上线判定本身不修改仓库与制品）。

### 通道现实约束（诚实性要求）

stable 通道上线动作（制品 + `latest.json` 放上真实 endpoint）的前置 = **T 4.10 三硬门槛 + 真实 endpoint**：

1. 正式密钥对已生成并配置（激活 production 公钥注入就绪 + updater stable 密钥对生成、私钥备份完成——「密钥生成与保管」的备份硬性流程）；
2. macOS 与 Linux 设备标识实机验证（FR-SH-09-H3）；
3. 正式构建在不含 `src-tauri/.secrets/` 的干净检出上通过（= L2）；
4. 真实 endpoint 已配置（替换占位 `.example` 域——当前仓库内 endpoint 为占位，永不解析）。

**未满足则停**：在此之前，自主发布最多走到 tag + 制品构建 + 证据归档；上线动作逐条判定上列门禁，任一未满足即停在归档一步。发布记录如实写「通道未上线」——占位 endpoint 状态下，任何「stable 已上线」的陈述都是不实记录，CHANGELOG 与证据表不得如此落笔。

## 制品命名规范

制品名称必须包含 OS 和架构标识：

| 平台 | 命名格式 | 示例 |
|------|---------|------|
| Windows x64 安装包 | `LumiCatch_{version}_x64-setup.exe` | `LumiCatch_0.1.0_x64-setup.exe` |
| Windows x64 便携版 | `LumiCatch_{version}_x64-portable.zip` | `LumiCatch_0.1.0_x64-portable.zip` |
| macOS Apple Silicon | `LumiCatch_{version}_aarch64.dmg` | `LumiCatch_0.1.0_aarch64.dmg` |
| macOS Intel | `LumiCatch_{version}_x64.dmg` | `LumiCatch_0.1.0_x64.dmg` |

Tauri bundler 的默认产物文件名即本表命名（`{productName}_{version}_{arch}-setup.exe` / `.dmg`）；`scripts/build.sh` 与 `build.ps1` 在打包后按本表现行版本号逐一核名（多出的旧版本产物会使门禁失败），并同门禁 NFR-RES-01 体积（<15MB）与产物秘密扫描（无 `.secrets` / `*.seed`）。

便携版 zip（`{version}_x64-portable.zip`）不由 bundler 产出（Tauri 2.13.1 Windows bundler 仅支持 msi/nsis——`BundleType` 枚举为 deb/rpm/appimage/pacman/msi/nsis/app/dmg，无 zip）：`build.sh` / `build.ps1` 在安装包构建后从同一 release 构建组装——`lumicatch.exe`、`WebView2Loader.dll`（与 resources map 相同的 webview2-com-sys OUT_DIR 来源，落在 exe 旁即加载器查找位置）、`sign_config.toml`、`portable.marker`（便携标记，见下节）。产出落 `bundle/portable/`，与安装包同受命名/体积（NFR-RES-01 <15MB）/秘密扫描三道门禁。

## 便携/安装共存探测规则（FR-SH-05）

便携与安装版以「**标记优先**」探测规则统一裁决，防止数据互踩：

1. **探测顺序**（应用启动时的数据目录解析，`app/data_dir.rs`）：
   1. `LUMICATCH_DATA_DIR` 重定向（开发/测试沙箱通道，正常用户不设置；**优先于一切**——测试沙箱绝不能误判为便携模式）；
   2. exe 同目录存在 `portable.marker` **文件**（存在性即语义，内容不读；目录同名不算）→ 便携模式，数据目录 = `<exe 目录>/data`；
   3. 均无 → Tauri `app_data_dir()`（安装版布局，`%APPDATA%\com.lumicatch.app`）。
2. **数据随行**：便携模式下数据库（`lumicatch.db`）、日志（`logs/`）、配置、收藏库默认根（`collections/`）全部落在 `<exe 目录>/data` 下——便携目录换位置（换盘/换机）即整体随行，无需迁移。安装版 `library.root` 显式设置过绝对路径的，按设置走（不随行，属用户显式选择）。
3. **共存不互踩**：同一台机器安装版与便携版并存时，安装版（exe 旁无标记）走 `%APPDATA%`，便携版（exe 旁有标记）走自身目录——两者数据目录互不相交，互不污染。用户从安装目录**复制** exe 到新目录并放入标记文件，即可得到一个独立数据面的便携副本。
4. **升级**：便携版升级 = 解压新版 zip 覆盖旧目录（`data/` 不在 zip 内，覆盖不触碰数据）。安装版与便携版各自独立升级，互不影响。
5. **卸载**：安装版卸载（NSIS）按卸载清单走 `%APPDATA%` 询问；便携版「卸载」= 删除整个程序目录（`data/` 在其内，随目录走）。卸载器不会触碰便携目录，便携目录也不会被安装版卸载波及。
6. **风险边界**：`portable.marker` 误删 → 该副本退回安装版布局（数据落 `%APPDATA%`，原 `data/` 目录原样保留、不迁移不删除）；`%APPDATA%` 里的旧数据不会与便携数据合并。

## Change Log 格式

```markdown
## [x.y.z] - YYYY-MM-DD

### Added
- 新功能描述

### Changed
- 变更描述

### Fixed
- 修复描述

### Removed
- 移除描述
```

## 卸载完整性

卸载时必须完成以下步骤：

1. 停止正在运行的进程
2. 取消开机自启注册（Windows 注册表 / macOS LaunchAgent）
3. 释放系统托盘
4. 询问用户是否删除程序数据（SQLite / Manifest / 下载文件 / 配置）
5. 清理临时文件和缓存

## 更新通道与 Updater 密钥保管（T 4.5 / FR-SH-06）

### 通道与密钥的关系

一个构建只属于一条更新通道，通道与激活适用范围取自同一个构建期变量 `LUMICATCH_RELEASE_CHANNEL`（`preview` / `beta` / `stable`）：

| 构建范围 | 更新通道 | endpoint 来源 |
|----------|----------|---------------|
| `preview` | 无通道（不检查更新，命令安静回答 `update_no_channel`） | — |
| `beta` | 内测通道 | `LUMICATCH_UPDATE_BETA_ENDPOINT`（构建期注入） |
| `stable` | 稳定通道 | `LUMICATCH_UPDATE_STABLE_ENDPOINT`（构建期注入） |

**每条通道一对独立密钥**：内测通道与稳定通道的 minisign 公钥不同（构建期 `LUMICATCH_UPDATER_PUBLIC_KEY` 按通道注入）。这是双通道安全模型的核心——泄露内测私钥不影响稳定通道（风险表的「泄露则换通道公钥发版」以通道隔离为前提），且内测版本先于稳定版本收到同一发布（两通道清单相互独立）。

### 密钥生成与保管

生成 minisign 密钥对（Tauri CLI 自带 signer）：

```bash
# 内测通道密钥对
pnpm tauri signer generate -w src-tauri/.secrets/updater-beta.key
# 稳定通道密钥对（正式密钥，T 4.10 发布门禁项）
pnpm tauri signer generate -w src-tauri/.secrets/updater-stable.key
```

**保管规则**（与激活码密钥 ACT-05 同一律）：

| 密钥 | 存放 | 入库 |
|------|------|------|
| 私钥（`.key`） | 仅本机 `src-tauri/.secrets/`（已 git-ignore），经仓库外渠道备份 | **绝不** |
| 公钥（生成的 `.pub` 内容） | 构建期环境变量 `LUMICATCH_UPDATER_PUBLIC_KEY` 注入 | 注入值不属源码 |

- **私钥备份**（正式密钥的硬性流程，发布前完成）：`updater-stable.key` 的备份至少两份离线介质（如加密移动硬盘 + 口令管理器条目），备份位置与口令分开放置；备份完成前不得发布任何 stable 构建。
- **丢失私钥 = 换通道公钥发版**：minisign 签名无法事后补签，私钥丢失后该通道的所有后续版本必须换新密钥对。轮换流程见下节。
- **泄露私钥 = 同样换通道**：怀疑泄露立即轮换该通道密钥对并从下一个版本起用新公钥签名。

### 密钥轮换流程

设当前版本为 N（旧公钥 `K_old` 在所有存量客户端里），轮换后的密钥为 `K_new`。**核心不变式：过渡版本 N+1 的包必须用旧私钥 `K_old` 签名**——存量客户端只信旧公钥，这一跳的验签才过；若过渡包用新私钥签，所有旧客户端卡死在升级桥上。正确顺序：

1. 生成新密钥对（`signer generate`），新私钥进入 `.secrets/` 并完成备份；
2. 发布**过渡版本 N+1**：包与清单仍用**旧私钥**签名（版本号正常递增，不需要跳版）——存量客户端从 N 升到 N+1 走旧公钥验签，升级桥不断；
3. **N+1 的构建**注入新公钥 `K_new`（`LUMICATCH_UPDATER_PUBLIC_KEY`，发布工程动作，非代码提交）——从此新客户端只信新公钥；
4. **N+2 起**的包用新私钥签名、清单与构建均走新钥——N+1 的客户端（已带新公钥）可正常升级到 N+2 及之后；
5. 旧私钥与新私钥在过渡期各自保管（过渡完成前旧私钥不可销毁）；
6. **丢失场景**（连旧私钥也没了）：无法完成过渡版本这一跳——只能让用户手动下载安装新版本（发布说明写明），旧通道就地废弃；
7. 发布说明记录轮换事实（哪个版本起换钥、过渡版本号、旧通道何时废弃）。

### 签名与发布制品

发布时给制品签名（`.sig` 文件即更新清单 `signature` 字段的来源——插件契约要求 `.sig` 文件全文 base64 一次后填入清单，`tauri build` 的 `--bundles` 流程会自动为 updater 制品生成）：

```bash
pnpm tauri build --bundles nsis  # TAURI_SIGNING_PRIVATE_KEY 环境变量携带私钥路径或内容
```

- 制品上传后，更新清单（`latest.json`）的 `signature` 字段填 `.sig` 文件全文的 base64；`platforms` 键按 `windows-x86_64-nsis`（或目标平台键）。
- 清单与制品同通道同密钥——用内测私钥签的包只进内测通道清单。
- 当前仓库内为占位 endpoint（`.example` 保留域，永不解析）；真实 endpoint 值与正式密钥对是 T 4.10 的发布门禁项，本任务只完成代码支持与文档化。
- 待 T 4.10 评估的加固：插件的 `require_signed_version`（签名 trusted comment 里的 `version:` 必须与清单宣告版本一致，防「新版本号配旧包」降级）只有 tauri.conf.json 的 `plugins.updater` 配置字段可开，`UpdaterBuilder` 无对应方法——per-lane 注入路线开不了。mock 的签名已带 `version:` 字段，将来启用只需改 `tauri.conf.json` 的 updater 节。



### 各步骤的承接（Windows NSIS）

| 步骤 | 承接 |
|------|------|
| 1 停止进程 | 卸载器：NSIS 模板检测到运行中的 `lumicatch.exe` 会先要求关闭，再执行移除 |
| 2 取消自启 | 卸载器删除 `HKCU\...\CurrentVersion\Run\LumiCatch`（静态注册表项）；应用内自启开关属 T 4.4 |
| 3 释放托盘 | 应用退出逻辑：进程退出即释放托盘图标（步骤 1 保证先退出） |
| 4 数据询问 | 卸载器：卸载确认页复选框**默认不勾选（保留数据）**；勾选后 `nsis-hooks.nsh` 先逐项列出将要删除的目录（`%APPDATA%\com.lumicatch.app` 数据目录与 `%LOCALAPPDATA%\com.lumicatch.app` 浏览器缓存）并二次确认（默认保留），再执行删除 |
| 5 清理缓存 | 卸载器（删除数据分支顺带删除 `%LOCALAPPDATA%` 缓存目录）；应用内临时文件由应用自身清理 |

- 已移到收藏库根目录（`library_root`）之外路径的数据永不被卸载器触碰；删除仅限数据目录本身。
- 静默卸载（`uninstall.exe /S`）保持默认保留；`/DELETEDATA` 参数走删除分支（自动化验证通道，`scripts/test-installer.ps1`）。
- 卸载器与数据目录的解析与应用一致：`LUMICATCH_DATA_DIR` 重定向时只把重定向目录当作数据根（开发/测试隔离通道，正常用户不会设置）。
