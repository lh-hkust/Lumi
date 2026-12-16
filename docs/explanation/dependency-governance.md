# 依赖治理

**三源检测 + R1–R4 升级决策分级 + Agent 自主执行程序。**

依赖治理回答一个问题：**本仓库的依赖现在健康吗？不健康时按什么规则升、升到什么线、怎么验证？** 规则固化自 CHANGELOG 的 DEP-B 先例（npm 区间内升级 / ESLint v10 deprecated 消警 / cargo MSRV 内升级 / 基线 lint 债务——见 [CHANGELOG.md](../../CHANGELOG.md) 的 DEP-B 条目），供任何 AI Agent（或人类）只读本文即可自主执行完整的依赖健康分析与升级决策，无需口头知识。

前置依赖与工具链基线（Rust / Node / pnpm 版本）见 [contributing.zh-CN.md](../contributing/contributing.zh-CN.md) 前置依赖表。仓库红线（纯 Rust 无 Python、逐文件暂存、禁 `git add .`）见 [AGENTS.md](../../AGENTS.md)。

## 一、三源检测手段

依赖健康状态由三个独立来源交叉判定：**构建日志**（编译器与安装器主动发出的警告）、**registry 元数据**（上游生态的最新状态）、**锁定约束**（本仓库主动设下的升级边界）。三源各有盲区——构建日志只覆盖已到警告线的项，registry 只覆盖 registry 里可见的字段，锁定约束只记录边界本身——任何单一来源都不足以定论，缺一源即缺证据。

### 1.1 构建日志源

Rust 侧：`cargo build` / `cargo clippy` 在编译期对 deprecated API 发出警告（lint 名 `deprecated`；重命名类提示含 "renamed" 措辞）。`#[allow(deprecated)]` 豁免会吃掉编译警告，因此 grep 日志之外必须加一道豁免清点（见 §4.2）。npm 侧：`pnpm install` 会在安装时打印 registry 下发的 deprecated 提示（DEP-B 先例：eslint v9 全线 EOL 的最初信号就是安装时提示）。

```bash
# 捕获 Rust 编译期 deprecation 警告 —— 当前基线 0 条（rustls ring 豁免已生效，见 §4.2）
cargo build 2>&1 | grep -iE "deprecated|renamed"
# 同上（clippy 全目标面）—— 当前基线 0 条
cargo clippy --all-targets 2>&1 | grep -iE "deprecated|renamed"
# 捕获安装期 registry deprecated 提示 —— 当前基线 0 条（DEP-B 消警后）
pnpm install 2>&1 | grep -iE "deprecated"
# 清点现存豁免（日志被豁免吃掉，必须单独数）—— 当前基线 13 处（4 生产 + 9 测试，均系 rustls ring provider）
grep -rn "allow(deprecated)" src-tauri/ --include="*.rs" | wc -l
```

> 命令在本仓库当前基线（main@8537293）真实跑通过；输出为空说明无未处置的警告，**命令本身可跑即是证据**（grep 无匹配时 exit 1 属正常）。管道前的命令必须以 stderr 合并（`2>&1`）运行——cargo 的警告走 stderr，不走 stdout。

### 1.2 registry 元数据源

registry 只读元数据回答两个问题：**lockfile 里的每个包是否被标 deprecated**（EOL 检测），以及**区间内最新版是什么**（漂移检测）。

**全量扫描（DEP-B 先例：319 包全扫描，现基线 lock 为 170 个去重 name@version）**——lockfile 的 `packages:` 段逐项提取后逐包探测：

```bash
# 1) 从 pnpm-lock.yaml 提取全部 name@version（去重，含传递依赖）
node -e '
const fs = require("fs");
const lock = fs.readFileSync("pnpm-lock.yaml", "utf8");
const section = (lock.split("\npackages:\n")[1] || "");
const set = new Set();
for (const m of section.matchAll(/^  '\''([^'\'']+)'\''/gm)) {
  const key = m[1].replace(/\+/g, "/");
  let at = key.startsWith("@") ? key.indexOf("@", 1) : key.indexOf("@");
  const name = key.slice(0, at);
  let version = key.slice(at + 1);
  const us = version.indexOf("_");        // 截断 peer-dep 后缀
  if (us > 0) version = version.slice(0, us);
  set.add(name + "@" + version);
}
console.log([...set].sort().join("\n"));
' > /tmp/lockfile-pkgs.txt

# 2) 逐包探测 registry deprecated 标记（pnpm view；npm view 走本机代理会被拦，见下）
while read p; do
  v=$(timeout 60 pnpm view "$p" deprecated 2>/dev/null)
  [ -n "$v" ] && echo "DEPRECATED: $p -> $v"
done < /tmp/lockfile-pkgs.txt
```

**区间内最新版查询**：

```bash
pnpm outdated                 # 前端：全依赖的 Current / Latest 现状
cargo update --dry-run        # Rust：MSRV 内可升的传递依赖清单
```

实测输出样例（`pnpm outdated`，节选；三列形态：`Current` = 锁内现值，`Latest` = registry 最新稳定——两列的差距按 §二 R1–R4 分级解读：区间内可动 = R1，跨区 = R3，跨锁定线 = R4）：

```
┌────────────────────────────┬─────────┬─────────┐
│ Package                    │ Current │ Latest  │
├────────────────────────────┼─────────┼─────────┤
│ @tauri-apps/api            │ 2.11.1  │ 2.13.0  │
│ @vitejs/plugin-react (dev) │ 5.2.0   │ 6.3.1   │
│ i18next                    │ 26.7.2  │ 27.2.11 │
│ react-router               │ 7.18.7  │ 8.5.3   │
│ typescript (dev)           │ 5.9.3   │ 7.0.2   │
└────────────────────────────┴─────────┴─────────┘
```

`cargo update --dry-run` 实测输出样例（节选）——注意首行的 MSRV 收敛语义（Rust 1.77.2 是 `src-tauri/Cargo.toml` 的 `rust-version` 声明，实际工具链 1.87 更低约束在 §1.3）：

```
Locking 7 packages to latest Rust 1.77.2 compatible versions
    Updating combine v4.6.9 -> v4.6.10
    Updating hashlink v0.12.2 -> v0.12.3 (requires Rust 1.85)
    Updating serde v1.0.229 -> v1.0.230
    ...
warning: not updating lockfile due to dry run
```

**读法**：`Updating X -> Y` 行是 MSRV 内可动的项（R1/R2 候选）；`requires Rust 1.85` 括注是版本自身的 MSRV 声明（1.85 ≤ 工具链 1.87，可升）；全无 Updating 行 = 锁定已收敛。cargo 不会列出「不可升」的行——被 §1.3 锁定线拦下的更新（如 tauri 2.12+）不会出现在 dry-run 输出里，须对照锁定清单解读。

**网络使用边界（硬规则）**：允许的网络动作**只有** `pnpm view` / `pnpm outdated` / `cargo update --dry-run` 这类只读 registry 元数据查询；**锁定变更（lock 与 manifest）只能经包管理器**（`pnpm update` / `cargo update`）落地，禁止手改 lockfile、禁止 curl 旁路下载。工具机网络现实：公司代理环境下 `npm view` 偶发被代理拦截（本机曾遇 407；`.npmrc` 注释亦记录有 504 / Artifactory 语境）——若 `npm view` 在代理环境下被拦（407 / 504 等），改用 `pnpm view`，pnpm 的 fetch 路径不受影响；`pnpm outdated` 对部分包会 ETIMEDOUT 重试后仍能出全表。本仓库 `.npmrc` 已把 registry 钉在公共 npm registry（防内网 Artifactory 泄漏进 lock），这是 DEP-B 立下的规则，不在本规范内改动。

### 1.3 锁定约束源

升级边界以 **lock / manifest 文件为权威**；下表的「当前锁定值」只是示例基线（会随治理演进腐化，**读文件、别背数值**）：

| 约束 | 权威文件 | 锁定含义 | 当前基线（示例） |
|------|---------|---------|-----------------|
| MSRV 工具链 | `rust-toolchain.toml` | rustc 版本天花板，一切 Rust 侧升级的先决条件 | 1.89.0 |
| tauri 双侧对齐 | `package.json`（`@tauri-apps/api` ~2.11、`@tauri-apps/cli` ~2.11）+ `src-tauri/Cargo.toml`（`tauri` ~2.11） | npm 侧与 Rust 侧同一 major.minor——错配会让运行时弹版本错误覆盖层而非应用 | ~2.11 线（2.11.6 / 2.11.1 / 2.11.5） |
| tauri 锁定 | `src-tauri/Cargo.toml` | 2.12+ 要求 rustc 1.90（> MSRV 1.89），不得跨线 | ~2.11 → 2.11.6 |
| single-instance 锁定 | `src-tauri/Cargo.toml` | 2.5 线抬 MSRV 到 1.90（> MSRV 1.89），不得跨线 | ~2.4 → 2.4.5 |
| rusqlite 锁定 | `src-tauri/Cargo.toml` | 旧边界 0.41 抬 MSRV 越过 1.87 基线；1.89 地板下 MSRV 感知解析器接受 0.43.0（全链验证过），锁定解除 | 0.43 → 0.43.0 |
| 前端区间约束 | `package.json` 各 `semver` 区间 + `pnpm-lock.yaml` | 区间决定 R1（区内刷新）与 R3（跨区）的分界 | 见 package.json |

补充：`Cargo.toml` 内每条 pin 都带注释理由（reqwest 的 no-provider 架构、rusqlite bundled、keyring 的 1.88 边界等）——动 pin 前先读注释，注释是决策记录的一部分。`Cargo.toml` 的 `rust-version` 是发布兼容下限与 cargo 解析的 MSRV 地板（1.89 工具链抬升时随抬到 1.89.0——MSRV 感知解析按它收敛，只抬工具链不动它则解析面纹丝不动），实际工具链约束取 `rust-toolchain.toml` 的 1.89——两个数字作用不同，勿混。

## 二、升级决策分级

检测出候选后按四级行事。**每级都绑定验证要求与提交纪律**；提交纪律全级统一——**lock 文件与 manifest 同一提交**（Phase-1 教训：Cargo.lock 必须随 Cargo.toml 提交；npm 侧 pnpm-lock.yaml 与 package.json 同理），且逐文件暂存、禁 `git add .`（[AGENTS.md](../../AGENTS.md) 红线）。

| 级 | 场景 | 决策 | 条件（全部满足才动） |
|----|------|------|---------------------|
| **R1** | 同 semver 区间内刷新（lockfile 级：`cargo update` / `pnpm update`，不改 manifest） | **默认允许** | `./scripts/check.sh` 8/8 全绿；Cargo.lock / pnpm-lock.yaml 与对应 manifest 同一提交（R1 只动 lock 也一样——lock 单独漂移=验证基线失锚） |
| **R2** | 跨 minor 且 MSRV 内（多为传递依赖被上游拉高） | **允许** | 全链验证（check.sh 8/8）+ CHANGELOG 记录（升级面：哪些包、为什么） |
| **R3** | major / EOL 强制升级（先例：eslint v9 全线 EOL → v10；deprecated 全线亦同） | **允许，但须独立专项任务** | EOL / deprecated 全线证据（§1.2 全量扫描 + §1.1 安装提示交叉）；**策略等价性验证**（先例：升级前后 lint 有效策略等价的对照法——见下） |
| **R4** | 跨 MSRV / 跨锁定线（如等 rustc 1.90 才能解锁 tauri 2.12+ / single-instance 2.5） | **默认不做，登记待决** | 解锁条件（如「rust-toolchain.toml 升 1.90」）写进登记，Issue 跟踪 |

**R3 的策略等价性验证（先例方法）**：升级工具链大版本时，必须证明「有效行为策略」前后等价，而不仅是测试通过。ESLint v9 → v10 先例的对照法：

1. **锁定行为面**：升级前导出当前生效的 lint 策略面（当时的等价物是列出启用的规则集合与关键插件版本）；
2. **升级后对照**：新版本下重新导出，比对**有效策略**是否等价——新 major 自带的新规则集（v6/v7 预设的 14 条 React-Compiler 级规则）不属于「等价」，须**显式钉住不启用**并留待专项决策；
3. **基线债务剥离**：升级引发的 lint/format 报错先做对照实验（原 lockfile 回装后问题仍在 = 基线既有债务，非升级引入）——先例中 prefer-const 与 39 个 prettier 不合规文件即由此判定，债务修复走独立 style 提交，不与升级混在一个变更里。

任何升级动作执行中若引发回归（check.sh 任一步红、或针对性回归失败）：**回退锁文件并记录原因**——`git checkout -- Cargo.lock pnpm-lock.yaml`（或对应文件），回退事实与原因写入 CHANGELOG / Issue。禁止「留着半升级状态修修补补」。

## 三、完整流程（Agent 自主执行程序）

依赖治理一次完整巡检的固定程序，任何 Agent 按序执行：

```
1. 捕获构建日志
   cargo build / cargo clippy 全量警告（§1.1 命令）→ 未处置 deprecated 警告清零验证
   pnpm install 的 deprecated 提示（§1.1 命令）
2. 三源收集
   构建日志源（§1.1）＋ registry 元数据源（§1.2 全量扫描 + outdated / dry-run）
   ＋ 锁定约束源（§1.3 读 rust-toolchain.toml / Cargo.toml / package.json 现值）
3. 分级分类（每项候选归入一级优先）
   P0  安全修复（上游披露漏洞，涉及已锁版本）        → 立即处理，最高优先
   P1  EOL / deprecated（§1.2 扫描命中或 §1.1 提示）→ 走 R3（或锁定线内能消的走 R2）
   P2  落后最新稳定版（§1.2 outdated / dry-run 命中） → 按 R1–R4 分级决策
   P3  纯漂移（区间内既有更新但无上述任何信号）      → 走 R1（默认允许）
4. 按分级决策（§二表格逐条核对条件）
5. 执行升级（如决策为动）
   逐文件暂存（git add <file> 逐个执行，禁 git add .）；
   lock 与 manifest 同一提交
6. check.sh 全链 + 针对性回归
   ./scripts/check.sh 8/8 全绿；P0/P1 项加针对性回归（如 R3 工具链升级 → lint 策略对照）
7. 证据表（§四格式：升级清单 + 前后版本 + 验证输出）
8. CHANGELOG 条目（双语，DEP-B 先例格式）；
   升级伴随缺陷 → Issue 登记（AGENTS.md：无 Issue 不闭缺陷）
```

> 第 3 步的 P0–P3 是**发现分类**（什么东西值得动），R1–R4 是**行动分级**（动的时候受什么约束）——同一候选先定 P 级决定紧迫度，再定 R 级决定路径与门槛。

## 四、记录与审计

### 4.1 依赖治理证据表

每次依赖治理动作（巡检、升级、回退）产出证据表，格式沿用「场景 | 验证方式 | 结果」结构（仓库外阶段包的交付工作流 §4 定义），扩展升级动作所需的版本事实列。DEP-B 先例的完备样例（升级清单 + 前后版本 + 验证输出三要素齐全）：

| 动作 | 包 | 前版本 | 后版本 | 验证方式 | 结果 |
|------|----|--------|--------|---------|------|
| 升级（R1 区间内） | vite | 8.3.8 | 8.4.1 | check.sh 8/8 + 构建产物比对 | ✅ 全绿 |
| 升级（R3 EOL 全线） | eslint | 9.39.5 | 10.16.0 | check.sh 8/8 + lint 策略等价对照 + 升级后全量 registry 扫描零 deprecated | ✅ 策略等价、消警确认 |
| 升级（R2 MSRV 内） | rustls 等 14 传递依赖 | 0.23.46 等 | 0.23.48 等 | check.sh 8/8 + 锁文件 diff 仅版本位（无增删包） | ✅ 全绿 |
| 回退 | （某包） | X | 回至 X | check.sh 复跑 + 回退原因 | ✅ 记录在案 |

证据表随任务交付物归档（PR 描述 / 阶段包 evidence 目录），**没有证据 = 没有治理**（与 AGENTS.md 的 Verification evidence 同一律）。

### 4.2 `#[allow(deprecated)]` 豁免登记

豁免不是消音开关，是**带理由的债务登记**：

1. **必须带注释理由**——豁免行旁的注释写清「为什么豁免、代价是什么、何时重访」。先例（rustls ring provider，现行 13 处豁免的唯一来源）：rustls 0.23.48 把 `crypto::ring::default_provider()` 标 deprecated（缺后量子支持），豁免理由 = PQ 替代品 aws-lc-rs 会把 cmake（aws-lc-sys）拉进构建，恰是 no-provider 架构要避免的依赖；重访条件 = PQ 策略决策。
2. **必须登记**——豁免清单（§1.1 的清点命令输出）是 §4.1 巡检证据表的固定行；豁免数变化（新增 / 移除）必须在 CHANGELOG 记录。
3. **不得新增无注释豁免**——新豁免缺注释理由视为 lint 债务，check 链虽不拦（豁免行合法），审计（本节）不认可。

## 五、与发布的关系

依赖治理动作不自动触发发布；「升级后要不要发版」按 [release-process.md](release-process.md) 的发布判据独立评估（本阶段 T D.1 扩写）。两条纪律互补：发布侧的门禁（check.sh 全链）就是治理侧 R1–R3 的最低验证面；治理侧的「lock 与 manifest 同提交」纪律保证发布侧任何时候干净检出都能按 lock 复现构建。

---

本规范的先例与证据链：[CHANGELOG.md](../../CHANGELOG.md) DEP-B 四条（npm 区间内升级 / ESLint v10 deprecated 消警 / cargo MSRV 内升级 / 基线 lint 债务）；工具与流程红线：[AGENTS.md](../../AGENTS.md)；前置环境：[contributing.zh-CN.md](../contributing/contributing.zh-CN.md) 前置依赖表。
