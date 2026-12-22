# 依赖治理

**三源检测 + 最小必要依赖 + 高危漏洞检测 + R1–R4 升级决策分级 + Agent 自主执行程序。**

依赖治理回答一个问题：**本仓库的依赖现在健康吗？不健康时按什么规则升、升到什么线、怎么验证？**（健康的三条腿：过时/EOL 状态[§一 三源]、必要且最小[§六]、无已知高危洞[§七]。）规则固化自 CHANGELOG 的 DEP-B 先例（npm 区间内升级 / ESLint v10 deprecated 消警 / cargo MSRV 内升级 / 基线 lint 债务——见 [CHANGELOG.md](../../CHANGELOG.md) 的 DEP-B 条目），供任何 AI Agent（或人类）只读本文即可自主执行完整的依赖健康分析与升级决策，无需口头知识。

前置依赖与工具链基线（Rust / Node / pnpm 版本；移动构建工具链基线——Android 臂，§八 R13 裁决的配套登记）见 [contributing.zh-CN.md](../contributing/contributing.zh-CN.md) 前置依赖表。仓库红线（纯 Rust 无 Python、逐文件暂存、禁 `git add .`）见 [AGENTS.md](../../AGENTS.md)。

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

**全量扫描（DEP-B 先例：319 包全扫描，现基线 lock 为 169 个去重 name@version——T D.9 跨线轮按同一脚本重算，前后同为 169，只有 `@tauri-apps/api` / `@tauri-apps/cli` 及其平台子包换版本）**——lockfile 的 `packages:` 段逐项提取后逐包探测：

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
│ @tauri-apps/api            │ 2.13.0  │ 2.13.0  │
│ @vitejs/plugin-react (dev) │ 5.2.0   │ 6.3.1   │
│ i18next                    │ 26.7.2  │ 27.2.11 │
│ react-router               │ 7.18.7  │ 8.5.3   │
│ typescript (dev)           │ 5.9.3   │ 7.0.2   │
└────────────────────────────┴─────────┴─────────┘
```

上面 `@tauri-apps/api` 那行是 T D.9 跨线后的快照：Current 与 Latest 相等即区间内已收敛（跨线前该行是 2.11.1 / 2.13.0，正是「跨锁定线 = R4」的典型读法）。其余各行仍是**读法示例**，不是当前值。

`cargo update --dry-run` 实测输出样例（节选，1.77.2 地板时期）——注意首行的 MSRV 收敛语义（数字取自 `src-tauri/Cargo.toml` 的 `rust-version` 声明——该地板已随工具链抬到 1.98.0，实际工具链同版，约束在 §1.3）：

```
Locking 7 packages to latest Rust 1.77.2 compatible versions
    Updating combine v4.6.9 -> v4.6.10
    Updating hashlink v0.12.2 -> v0.12.3 (requires Rust 1.85)
    Updating serde v1.0.229 -> v1.0.230
    ...
warning: not updating lockfile due to dry run
```

**读法**：`Updating X -> Y` 行是 MSRV 内可动的项（R1/R2 候选）；`requires Rust 1.85` 括注是版本自身的 MSRV 声明（1.85 ≤ 工具链 1.98，可升）；全无 Updating 行 = 锁定已收敛。cargo 不会列出「不可升」的行——被 §1.3 锁定线拦下的更新（如 tauri 2.12+）不会出现在 dry-run 输出里，须对照锁定清单解读。

**网络使用边界（硬规则）**：允许的网络动作**只有** `pnpm view` / `pnpm outdated` / `cargo update --dry-run` 这类只读 registry 元数据查询（加上 §七 vuln lane 的 `pnpm audit` / advisory-db fetch）；**锁定变更（lock 与 manifest）只能经包管理器**（`pnpm update` / `cargo update`）落地，禁止手改 lockfile、禁止 curl 旁路下载。工具机网络现实：公司代理环境下 `npm view` 偶发被代理拦截（本机曾遇 407；`.npmrc` 注释亦记录有 504 / Artifactory 语境）——若 `npm view` 在代理环境下被拦（407 / 504 等），改用 `pnpm view`，pnpm 的 fetch 路径不受影响；`pnpm outdated` 对部分包会 ETIMEDOUT 重试后仍能出全表。本仓库 `.npmrc` 已把 registry 钉在公共 npm registry（防内网 Artifactory 泄漏进 lock），这是 DEP-B 立下的规则，不在本规范内改动。

> **机器条件注记（2026-12-15 dep-inspection-r1 巡检轮的诊断结论，非普适规则）**：该轮 `pnpm update` 四轮全挂（每轮约 290 条 ERR_PNPM_META_FETCH_FAIL）的根因是**项目 `.npmrc` 的 `proxy=""/https-proxy=""` 空值覆盖**——DEP-B 时期为绕开公司代理直连公共 registry 而设；install 的直连下载通道在该配置下可用，但 update 的批量并发元数据 fetch 在空代理串下走进死通道。**该机器上被实证可用的通道**：显式 `npm_config_proxy=http://proxysg.huawei.com:8080 npm_config_https_proxy=http://proxysg.huawei.com:8080` 前置环境变量（update 28.6s 完成）。这是「pnpm view 单发可用、唯批量 update 必挂」现象的闭环解释，诊断链与解法全文见巡检证据（phases/evidence/docs-governance/dep-inspection-r1/inspection-evidence.md「六、补轮」）。**其他机器以本机实际为准**：空 proxy 值覆盖是否致命取决于该机代理拓扑，照搬本注记前先以一次 `pnpm outdated` 探路。`.npmrc` 本身不在本规范内改动（DEP-B 规则），该事实的登记位置即此处。

### 1.3 锁定约束源

升级边界以 **lock / manifest 文件为权威**；下表的「当前锁定值」只是示例基线（会随治理演进腐化，**读文件、别背数值**）：

| 约束 | 权威文件 | 锁定含义 | 当前基线（示例） |
|------|---------|---------|-----------------|
| MSRV 工具链 | `rust-toolchain.toml` | rustc 版本天花板，一切 Rust 侧升级的先决条件 | 1.98.0 |
| tauri 双侧对齐 | `package.json`（`@tauri-apps/api` ~2.13、`@tauri-apps/cli` ~2.13）+ `src-tauri/Cargo.toml`（`tauri` ~2.13） | npm 侧与 Rust 侧同一 major.minor——错配会让运行时弹版本错误覆盖层而非应用 | ~2.13 线（2.13.0 / 2.13.0 / 2.13.1） |
| tauri 锁定 | `src-tauri/Cargo.toml` | **已跨线（T D.9）**：原锁定线是 2.12+ 的「rustc 1.90」门槛，1.98 地板使其到期，跨线专项即 T D.9——`tauri ~2.13` 与 npm 双侧同轮落地；`tauri-build` 随线到 ~2.8（2.13.0 自己的 build-dep 期望是 `^2.8.0`，而 2.8.0 又建在 tauri-codegen ~2.8.0 / tauri-utils ~2.11.0 上） | ~2.13 → 2.13.0 |
| single-instance 锁定 | `src-tauri/Cargo.toml` | **已跨线（T D.9）**：原锁定线是 2.5 线的「rustc 1.90」门槛，1.98 地板使其到期；2.5.5 要求 `tauri ^2.12`，与 tauri 跨线互为前提，故两条线同轮移动 | ~2.5 → 2.5.5 |
| updater 锁定（zip 传递线） | `src-tauri/Cargo.toml` | **已跨线（T D.9，LED-003 修复线）**：`tauri-plugin-updater ~2.14` → 2.14.1 依赖 `zip ^9`，取代 2.12.0 的 `zip = "4"`；六洞（1 critical + 2 high）随之清零，见 §7.3/§7.4 | ~2.14 → 2.14.1（zip 9.9.0） |
| rusqlite 锁定 | `src-tauri/Cargo.toml` | 旧边界 0.41 抬 MSRV 越过 1.87 基线；1.89 地板下 MSRV 感知解析器接受 0.43.0（全链验证过），锁定解除 | 0.43 → 0.43.0 |
| keyring major（4.x 专项） | `src-tauri/Cargo.toml` | **已完成（T D.10）**：`~3.6` → `~4.2`，即历次登记「4.x major 另立专项」的落地。4.x 把 crate 拆成 `keyring-core ^1` + 各平台 store 包，`windows-native` 特性名退役；`default-features = false, features = ["v1"]` 只留 v1 兼容门面（`v1` 自己装平台 store，Windows 侧即 `windows-native-keyring-store` → 凭据管理器），`cli` 模式不可达。锁内随行 `keyring-core` / `windows-native-keyring-store`（Windows 编译），macOS/Linux 的 store 树（apple/zbus-secret-service → secret-service + RustCrypto 0.13 + num 系）**只入锁不参与 Windows 编译**——与 GTK/WebKitGTK 家族同形，供将来的平台任务直接改用 | ~4.2 → 4.2.0 |
| 前端区间约束 | `package.json` 各 `semver` 区间 + `pnpm-lock.yaml` | 区间决定 R1（区内刷新）与 R3（跨区）的分界 | 见 package.json |

补充：`Cargo.toml` 内每条 pin 都带注释理由（reqwest 的 no-provider 架构、rusqlite bundled、keyring 的 4.x major 专项——已完成、注释保留为决策史，等）——动 pin 前先读注释，注释是决策记录的一部分。`Cargo.toml` 的 `rust-version` 是发布兼容下限与 cargo 解析的 MSRV 地板（1.89 / 1.98 两次工具链抬升时逐次随抬到 1.98.0——MSRV 感知解析按它收敛，只抬工具链不动它则解析面纹丝不动），实际工具链约束取 `rust-toolchain.toml` 的 1.98——两个数字作用不同，勿混。

**tauri 构建器栈的 precise-hold 配方（历史记录，已随 T D.9 跨线日落）**：下面这段只作为决策史保留——`tauri ~2.13` 跨线已完成，构建器栈 2.8.0 / 2.11.0 现在就是 tauri 2.13.0 自身要求的线（`tauri-macros ~2.8.0` / `tauri-utils ~2.11.0`），裸 `cargo update` 不再需要回钉。跨线之前的情形是：cargo 侧的锁定刷新必须按下列顺序回钉，否则会选中按 tauri 2.13 的错误与配置面生成的 `tauri-macros` / `tauri-codegen` / `tauri-plugin` 2.8.0 + `tauri-utils` 2.11.0 线，那条线对当时 pin 住的 `tauri 2.11.6` 编译不过：

```
cargo update
cargo update -p tauri-macros  --precise 2.6.3
cargo update -p tauri-codegen --precise 2.6.3
cargo update -p tauri-plugin  --precise 2.6.3
cargo update -p tauri-utils   --precise 2.9.3
```

实测结果：回钉后**包集合与基线完全一致（658/658 name+version，零增删）**；只有 **13 条 `windows-sys` / `windows-core` 依赖边重新解析到 lock 中已存在的更低线索**（arboard→0.59.0、muda→0.60.2、winapi-util→0.52.0、iana-time-zone→windows-core 0.61.2 等；`git diff --numstat` 13 插入 / 13 删除、13 个 hunk，`diff -u` 全文 119 行含上下文）。**回钉形态与基线形态均通过 `cargo metadata --locked`**；这份边级差异属预期——不是重排，是真实的解析版本回落，故判别标准只看**包集合是否零增删**，不看字节。裸 `cargo update` 后直接构建的失败面是 `tauri` lib 的 10 个错误（E0599 ×9 + E0063 ×1）。

## 二、升级决策分级

检测出候选后按四级行事。**每级都绑定验证要求与提交纪律**；提交纪律全级统一——**lock 文件与 manifest 同一提交**（Phase-1 教训：Cargo.lock 必须随 Cargo.toml 提交；npm 侧 pnpm-lock.yaml 与 package.json 同理），且逐文件暂存、禁 `git add .`（[AGENTS.md](../../AGENTS.md) 红线）。

| 级 | 场景 | 决策 | 条件（全部满足才动） |
|----|------|------|---------------------|
| **R1** | 同 semver 区间内刷新（lockfile 级：`cargo update` / `pnpm update`，不改 manifest） | **默认允许** | `./scripts/check.sh` 9/9 全绿；Cargo.lock / pnpm-lock.yaml 与对应 manifest 同一提交（R1 只动 lock 也一样——lock 单独漂移=验证基线失锚）；cargo 侧的 tauri 构建器栈守卫**已随 T D.9 跨线日落**（见下方守卫末段），裸 `cargo update` 恢复为完整的 R1 动作 |
| **R2** | 跨 minor 且 MSRV 内（多为传递依赖被上游拉高） | **允许** | 全链验证（check.sh 9/9）+ CHANGELOG 记录（升级面：哪些包、为什么） |
| **R3** | major / EOL 强制升级（先例：eslint v9 全线 EOL → v10；deprecated 全线亦同） | **允许，但须独立专项任务** | EOL / deprecated 全线证据（§1.2 全量扫描 + §1.1 安装提示交叉）；**策略等价性验证**（先例：升级前后 lint 有效策略等价的对照法——见下） |
| **R4** | 跨 MSRV / 跨锁定线（先例：tauri 2.12+ / single-instance 2.5 / updater 2.14 的跨线升级，三者已由 T D.9 一并执行） | **默认不做，登记待决** | 解锁条件（如「rust-toolchain.toml 升到某版」）写进登记，Issue 跟踪 |

> **R1 守卫（cargo 侧，2026-12-18 裁决；同日随 T D.9 日落）**：**该守卫已失效，裸 `cargo update` 恢复为完整的 R1 动作**——它存在的前提是「pin 住的 `tauri 2.11.6` + 被解析器选中的 2.8.0 构建器栈」，而 T D.9 已把 tauri 跨到 2.13.0，那组构建器栈正是 2.13.0 自己要求的线，同一栈内自洽。
>
> 历史记录（为什么曾需要回钉）：自 1.98 地板起，`cargo update` 会选中 tauri **构建器栈**的新版本线（`tauri-macros` / `tauri-codegen` / `tauri-plugin` 2.8.0、`tauri-utils` 2.11.0），那组版本按 tauri 2.13 的错误与配置面生成，对当时 pin 住的 `tauri 2.11.6` **编译不过**（`tauri-macros 2.8.0` 的 `do_menu_item!` 展开出仅 2.13 才有的 `Error::UnexpectedMenuKind`；`tauri-utils 2.11.0` 新增 `AppConfig` 字段，2.11.6 不填）。因此 `tauri ~2.13` 跨线之前，cargo 侧的 R1 刷新必须以 precise-hold 配方回钉并跑全链验证：`cargo update` 之后依次 `cargo update -p tauri-macros --precise 2.6.3`、`cargo update -p tauri-codegen --precise 2.6.3`、`cargo update -p tauri-plugin --precise 2.6.3`、`cargo update -p tauri-utils --precise 2.9.3`；裸 `cargo update` 当时不视为 R1 完成。回钉后**包集合与基线完全一致（658/658，零增删）**，只有 **13 条 `windows-sys` / `windows-core` 依赖边重新解析到 lock 中已存在的更低线索**（不是重排，是真实的解析版本回落）；回钉形态与基线形态都通过 `cargo metadata --locked`。配方与实测输出见 §1.3 的 precise-hold 段与 `src-tauri/Cargo.toml` 的 `tauri` 注释。

**R3 的策略等价性验证（先例方法）**：升级工具链大版本时，必须证明「有效行为策略」前后等价，而不仅是测试通过。ESLint v9 → v10 先例的对照法：

1. **锁定行为面**：升级前导出当前生效的 lint 策略面（当时的等价物是列出启用的规则集合与关键插件版本）；
2. **升级后对照**：新版本下重新导出，比对**有效策略**是否等价——新 major 自带的新规则集（v6/v7 预设的 14 条 React-Compiler 级规则）不属于「等价」，须**显式钉住不启用**并留待专项决策；
3. **基线债务剥离**：升级引发的 lint/format 报错先做对照实验（原 lockfile 回装后问题仍在 = 基线既有债务，非升级引入）——先例中 prefer-const 与 39 个 prettier 不合规文件即由此判定，债务修复走独立 style 提交，不与升级混在一个变更里。

任何升级动作执行中若引发回归（check.sh 任一步红、或针对性回归失败）：**回退锁文件并记录原因**——`git checkout -- Cargo.lock pnpm-lock.yaml`（或对应文件），回退事实与原因写入 CHANGELOG / Issue。禁止「留着半升级状态修修补补」。

**「零增删包」的准确口径**（巡检轮与 R1/R2 执行轮都要用到的判读基准）：**我方的承诺面是「不新增直接依赖决策、不主动移除任何依赖」**——manifest 不新增条目、不删条目；而 **lock 的传递树随版本位升级自然发生增减（上游传递树修剪），如实记录即合规、不算违反零增删**。两先例（均出自 CHANGELOG 的 R1 巡检条目，[CHANGELOG.md](../../CHANGELOG.md)「Dependency-governance first inspection, R1 refresh」）：

- **npm 侧 esrecurse**：esrecurse 4.3.0 与 @types/esrecurse 4.3.1 随 eslint-scope 9.1.2→9.1.3 离树——上游 9.1.3 自身删掉了这两个依赖（registry 端点核验：9.1.3 的 deps 只剩 estraverse+@types/estree），不是我方移除；
- **Rust 侧 schannel**：schannel 0.1.30→0.1.31 掉了一条 windows-sys 依赖边（该 crate 仍被 lock 其他包引用，非删包）——上游版本自身收窄了依赖面。

判读规则：lock diff 出现包名级增减时，先查该增减**是否由我方 manifest 变更引起**——不是（纯上游修剪随版本位迁移），照实记入证据表即可；是（我方新增/删除了直接依赖），那不是「修剪」而是选型动作，走 §六 的选型原则与对应 R 级。

## 三、完整流程（Agent 自主执行程序）

依赖治理一次完整巡检的固定程序，任何 Agent 按序执行：

```
1. 捕获构建日志
   cargo build / cargo clippy 全量警告（§1.1 命令）→ 未处置 deprecated 警告清零验证
   pnpm install 的 deprecated 提示（§1.1 命令）
2. 最小依赖审计（§六 使用面法：直接依赖逐个 grep 计数 → 零使用候选人工复核）
3. 三源收集 + 漏洞检测源
   构建日志源（§1.1）＋ registry 元数据源（§1.2 全量扫描 + outdated / dry-run）
   ＋ 锁定约束源（§1.3 读 rust-toolchain.toml / Cargo.toml / package.json 现值）
   ＋ 漏洞检测源（§七 vuln lane：cargo audit + pnpm audit；离线/工具坏 = 诚实降级登记）
4. 分级分类（每项候选归入一级优先）
   P0  安全修复（上游披露漏洞，涉及已锁版本）        → 立即处理，最高优先
   P1  EOL / deprecated（§1.2 扫描命中或 §1.1 提示）→ 走 R3（或锁定线内能消的走 R2）
   P2  落后最新稳定版（§1.2 outdated / dry-run 命中） → 按 R1–R4 分级决策
   P3  纯漂移（区间内既有更新但无上述任何信号）      → 走 R1（默认允许）
5. 按分级决策（§二表格逐条核对条件；未用依赖/载体替换候选按 §六映射 R2/R3）
6. 执行升级（如决策为动）
   逐文件暂存（git add <file> 逐个执行，禁 git add .）；
   lock 与 manifest 同一提交
7. check.sh 全链 + 针对性回归
   ./scripts/check.sh 9/9 全绿；P0/P1 项加针对性回归（如 R3 工具链升级 → lint 策略对照）
8. 证据表（§四格式：升级清单 + 前后版本 + 验证输出）
9. CHANGELOG 条目（双语，DEP-B 先例格式）；
   升级伴随缺陷 → Issue 登记（AGENTS.md：无 Issue 不闭缺陷）
```

> 第 4 步的 P0–P3 是**发现分类**（什么东西值得动），R1–R4 是**行动分级**（动的时候受什么约束）——同一候选先定 P 级决定紧迫度，再定 R 级决定路径与门槛。第 2 步（最小依赖审计）与第 3 步内的漏洞检测源是 v2 扩入的两个新 lane（§六 / §七），前者产出「使用面表」，后者产出「漏洞登记表」，都进第 8 步证据表。

## 四、记录与审计

### 4.1 依赖治理证据表

每次依赖治理动作（巡检、升级、回退）产出证据表，格式沿用「场景 | 验证方式 | 结果」结构（仓库外阶段包的交付工作流 §4 定义），扩展升级动作所需的版本事实列。DEP-B 先例的完备样例（升级清单 + 前后版本 + 验证输出三要素齐全）：

| 动作 | 包 | 前版本 | 后版本 | 验证方式 | 结果 |
|------|----|--------|--------|---------|------|
| 升级（R1 区间内） | vite | 8.3.8 | 8.4.1 | check.sh 9/9 + 构建产物比对 | ✅ 全绿 |
| 升级（R3 EOL 全线） | eslint | 9.39.5 | 10.16.0 | check.sh 9/9 + lint 策略等价对照 + 升级后全量 registry 扫描零 deprecated | ✅ 策略等价、消警确认 |
| 升级（R2 MSRV 内） | rustls 等 14 传递依赖 | 0.23.46 等 | 0.23.48 等 | check.sh 9/9 + 锁文件 diff 仅版本位（无增删包） | ✅ 全绿 |
| 回退 | （某包） | X | 回至 X | check.sh 复跑 + 回退原因 | ✅ 记录在案 |

每次**巡检轮**（不论是否有升级动作）证据表另含三个固定行（§六 / §七 两个 lane 的产出；dep-governance-v2 首跑的实例见 phases/evidence/docs-governance/dep-governance-v2/）：

| 动作 | 对象 | 验证方式 | 结果 |
|------|------|---------|------|
| 最小依赖审计（§六） | 全部直接依赖（Rust `[dependencies]` 与 target 段 + npm dependencies/devDependencies） | 使用面 grep 双计数（Rust：全词 + `crate::` 路径式；npm：src/ import 计数 + devDeps 的 scripts/tsconfig 语义判读）+ 零使用候选人工复核 | 使用面表（零使用候选数 / 人工判读形态记录） |
| 漏洞检测 Rust 侧（§七） | Cargo.lock 全树 | cargo audit（离线时 `--no-fetch` 或 `--db` 本地库；工具不可用 = 降级登记「本轮未扫描，理由 X」） | 漏洞清单（ID / severity / 修复线）或降级记录 |
| 漏洞检测 npm 侧（§七） | pnpm-lock.yaml 全树 | pnpm audit（需网络；不可用 = 降级登记） | 漏洞清单或零漏洞断言 |

证据表随任务交付物归档（PR 描述 / 阶段包 evidence 目录），**没有证据 = 没有治理**（与 AGENTS.md 的 Verification evidence 同一律）。

### 4.2 `#[allow(deprecated)]` 豁免登记

豁免不是消音开关，是**带理由的债务登记**：

1. **必须带注释理由**——豁免行旁的注释写清「为什么豁免、代价是什么、何时重访」。先例（rustls ring provider，现行 13 处豁免的唯一来源）：rustls 0.23.48 把 `crypto::ring::default_provider()` 标 deprecated（缺后量子支持），豁免理由 = PQ 替代品 aws-lc-rs 会把 cmake（aws-lc-sys）拉进构建，恰是 no-provider 架构要避免的依赖；重访条件 = PQ 策略决策。
2. **必须登记**——豁免清单（§1.1 的清点命令输出）是 §4.1 巡检证据表的固定行；豁免数变化（新增 / 移除）必须在 CHANGELOG 记录。
3. **不得新增无注释豁免**——新豁免缺注释理由视为 lint 债务，check 链虽不拦（豁免行合法），审计（本节）不认可。

## 五、与发布的关系

依赖治理动作不自动触发发布；「升级后要不要发版」按 [release-process.md](release-process.md) 的发布判据独立评估（本阶段 T D.1 扩写）。两条纪律互补：发布侧的门禁（check.sh 全链）就是治理侧 R1–R3 的最低验证面；治理侧的「lock 与 manifest 同提交」纪律保证发布侧任何时候干净检出都能按 lock 复现构建。

**漏洞检测与发布的衔接（软建议，非硬门槛）**：发布阶梯 L1 的 check.sh **不含漏洞扫描**（§七 定位铁律——vuln lane 永不进 check.sh 硬门禁），但**发布前的巡检轮建议跑一次 vuln lane 并把结果（cargo audit + pnpm audit 输出，或降级登记）入证据表**——高危发现（尤其 critical）应在发布决策里显式权衡：能修则修（跨 R 级走 R3 专项、验证面不降），修不了则带已知洞发布须在发布记录里如实登记。这是建议不是门槛：离线/工具不可用时发布不受阻，降级登记如实即可。

## 六、最小必要依赖

回答第四个问题：**本仓库引的每个依赖都是「必要且最小」的吗？** 两个子面：**选型面**（新依赖进门时怎么挑载体）与**审计面**（存量依赖怎么证明自己还在被用）。本 lane 已纳入 §三 巡检流程（第 2 步），产出使用面表进 §4.1 证据表。

### 6.1 选型原则（三级递进，新依赖进门时逐级下探）

1. **同 crate 用 features 关窄（首选）**——同一个 crate 能满足需求时，`default-features = false` + 显式 features 只编译用到的面。**仓库先例：sysinfo**——`sysinfo = { version = "~0.32", default-features = false, features = ["system"] }`：闲时判定只读 CPU 采样面，默认 features 会拉进 disk/network/component/user 面与 rayon（Cargo.toml 注释原话："none of which the idle judge reads"）。同型先例还有 reqwest（`default-features = false` + `rustls-no-provider`——把 provider 选择权留给调用方，aws-lc-sys/cmake 不进门）与 rusqlite（只开 `bundled`）、rustls（只开 `ring`）、serde/serde_json/tokio/tracing-subscriber（各自只开用到的 feature）——本仓库对 features 关窄已是惯例，选型时照此下探。
2. **框架官方最小子包（次选）**——同框架能满足需求时选官方最小子包而非整个框架。**仓库先例：@radix-ui/react-dialog 与 @radix-ui/react-switch**——UI 只用 dialog/switch 两个原语，就各引一个子包，从未全量引入 `radix-ui`；每个原语一条依赖边，用几个引几个。
3. **全量引入（末选，须举证）**——前两级都不可行、必须整包引入时，**在 Cargo.toml / package.json 的 pin 注释里写明「为什么需要全量」**（哪个面在用、为什么关不掉、代价是什么）。举证写法参照 Cargo.toml 既有 pin 注释（reqwest 的 no-provider 架构注释即全量级举证的模板：写清默认 features 会拉什么、为什么不能要）。**缺举证的全量引入在审计（本节）不认可**——与 §4.2 无注释豁免同一待遇。

### 6.2 离线审计方法（存量依赖的使用面证明）

**基准方法 = grep 使用面（零依赖、离线、任何机器可跑）**：对 manifest 的每个直接依赖，在源码树里做**双计数**——

```bash
# Rust 侧（src-tauri 下；全词计数含注释/文档，路径式计数只认代码引用）
grep -rwc --include="*.rs" -- "<crate名>" src tests | awk -F: '{s+=$NF} END {print s+0}'
grep -rEc --include="*.rs" "(^|[^A-Za-z0-9_])<crate名下划线形式>::" src tests | awk -F: '{s+=$NF} END {print s+0}'

# npm 侧（仓库根下；runtime 依赖数 src/ 的 import，devDependencies 另查根配置文件与 scripts bin）
grep -rE "(from|import|require)[^;]*['\"]<pkg>(/|['\"])" src | wc -l
```

**判读铁律：零使用 ≠ 直接判死刑**。grep 挂 0 的项必须人工判断——已知的「假零」形态（dep-governance-v2 首跑全数遇到，见 minimal-deps-audit.md）：

- **宏 / 属性宏 / 构建期使用**（如 `async-trait`：代码写 `async_trait::` 与 `#[async_trait]`，全词计数恒 0——43 处路径 + 67 处属性全是使用面）；
- **连字符 crate 的路径形态**（crate 名 `tauri-plugin-single-instance` 在代码里写 `tauri_plugin_single_instance::`——全词计数失灵，路径式计数才是真值）；
- **类型/编译器语义包**（npm 的 `@types/*` 与 `typescript`：不出现在任何 import 里，是 tsc 的编译语义——缺了立即编译报错）；
- **bin 消费**（eslint / prettier / `@tauri-apps/cli`：使用面在 package.json scripts 的命令与 shell 调用里）；
- **CSS 构建期 @import**（tailwindcss / tw-animate-css：消费点是 `src/index.css` 的 `@import`，不是 JS import）；
- **cfg 门控源码**（`[target.'cfg(not(windows)')'.dependencies]` 段的 crate：源码在树、当前平台编译不到，grep 文本面仍命中）。

反向形态同样要判读：**全词计数虚高**≠重使用（`toml` 157 处全词命中多为 `sign_config.toml` 文件名与注释，真使用面是 14 处 `toml::` 路径；`url` 970 处多为注释里的 URL 字样，真值 67）——所以必须双计数并读，单一计数两头都会误判。

**工具可选项（非必需）**：`cargo machete`（Rust 未用依赖检测）与 `npx knip`（npm 未用导出/依赖检测）可加速定位，但**未安装时 grep 双计数 + 人工判读即充分**（工具本身也会被上述形态骗——宏使用与类型语义它报不准，结论仍须人工复核）。零使用候选经人工复核确认为「真零使用」后，才进入处置：

### 6.3 与 R 阶的映射（处置路径）

| 发现 | 处置 | R 阶 | 验证面 |
|------|------|------|--------|
| 真零使用依赖（复核后确认） | 移除 | **R2**（跨位移动作、非同区间刷新） | check.sh 全链 + CHANGELOG 记录（移除清单 + 证据表更新） |
| 全量引入可换最小载体（features 能关 / 子包能替） | 换载体 | **R3**（语义变更：feature 面变化即编译面/行为面变化） | R3 专项全套：策略等价性验证（换前后的行为面对照）+ check.sh 全链，一个不能少 |
| 无举证的全量引入 | 补举证注释或降级 | 文档位 | §6.1 第 3 级要求的 pin 注释补齐 |

移除与换载体都不许顺手做——各自按对应 R 阶的全套纪律走（§二表格条件逐条核对），这是最小依赖 lane 与升级 ladder 的接点。

### 6.4 巡检接入

§三 完整流程第 2 步（捕获构建日志之后、三源收集之前）固定执行本 lane：直接依赖全列 → 双计数 → 使用面表（进 §4.1 证据表固定行）→ 零使用候选人工复核（真零 → R2 候选；假零 → 形态记录进表）。首跑基线（2026-12-17，dep-governance-v2）：Rust 33 + npm 12 runtime + 19 dev = **64/64 全部使用中，零移除候选**——存量依赖面当前已是最小必要形态（sysinfo 关窄 / radix 子包化 / reqwest 关默认全是存量实证；33 项中的 rfd 系 rebase 并入的并行会话新增，审计表已随交付树补齐——**直接依赖清单以交付树 manifest 为准**，这是使用面表必须每轮重跑的原因）。

## 七、高危漏洞检测

回答第五个问题：**已锁的依赖版本有没有已知高危漏洞？** 本 lane 是**三源之外的第四条检测通道**（§三 第 3 步的漏洞检测源），双工具成文。

### 7.1 双工具

| 工具 | 侧 | 授权事实 | 离线兼容 |
|------|----|---------|---------|
| **cargo audit** | Rust（RustSec advisory-db 对照 Cargo.lock） | **无需任何账号授权**——RustSec advisory-db 是公开 git 库（github.com/rustsec/advisory-db），clone 与 fetch 皆匿名 | **完全兼容**：先 `git clone https://github.com/rustsec/advisory-db` 到本地目录（或用默认 `~/.cargo/advisory-db`，cargo audit 首跑会自动 fetch 一次），之后 `cargo audit --db <本地路径>`（或 `--no-fetch` 用已拉取的库）**完全离线运行**——本机已实证（2026-12-17 轮：`cargo audit --no-fetch` 的漏洞结论与在线轮逐条一致——两轮均为 zip 6 条同 severity；警告数 11→14 的差异系 advisory-db 随 rebase 并入 rfd 的 zbus 4.x 双版本线增长，不涉漏洞结论）。本机无 cargo-audit 时 `cargo install cargo-audit` 安装 |
| **pnpm audit** | npm（registry 漏洞库对照 pnpm-lock.yaml） | registry 匿名端点，**免密**；需网络 | 不离线——离线时降级登记（§7.2）。替代源 OSV.dev 查询同样免密（亦需网络） |

```bash
cargo audit            # Rust 侧（exit 1 = 有发现，报告语义非构建失败）
cargo audit --no-fetch # 离线轮（读已拉取的 ~/.cargo/advisory-db，零联网）
cargo audit --db <本地advisory-db路径>   # 显式本地库（多机共享同一份 clone）
pnpm audit             # npm 侧（exit 0 = 零漏洞）
```

### 7.2 定位铁律（与 i18n / artifact 门禁的本质区别）

**漏洞检测是巡检轮动作，永不进 check.sh 硬门禁。** 理由与后果：

- i18n gate / artifact fake-data gate 是**本仓库自己产生的、每轮必可判定的**硬不变量——离线也能跑、失败就该拦构建。漏洞检测依赖**外部数据库的鲜活度**（advisory-db 是否拉到、registry 端点是否可达、工具本身是否损坏——dep-inspection-r1 就遇到 cargo-audit 0.21.2 解析不了 advisory-db 新条目 CVSS 4.0 的工具损坏），把它做成门禁等于让外部世界的可用性决定本仓库能否构建。
- 因此：**离线 / 工具不可用时 = 诚实降级**——证据表登记「本轮未扫描，理由 X（离线 / 工具损坏附诊断输出 / 网络不可达）」，**禁止假通过**（不许为了表格好看编造零漏洞）、**禁止阻断构建**（check.sh 不含本 lane，构建照常）。工具损坏时可尝试更新工具或 advisory-db 后重试（dep-governance-v2 轮：0.21.2 → 0.22.1 重试即修复）；仍坏则如实登记降级。
- 这**不是**降低诚实标准——降级登记本身就是证据（「没测」被如实记录，与「测了零漏洞」严格区分）；假通过才是对 §4.1「没有证据 = 没有治理」的违反。

### 7.3 P0 处置规则

- **高危发现 = P0 最高优先**：RustSec severity high/critical（含 cargo audit 输出里 severity ≥7 的条目）或 npm audit critical/high 命中已锁版本 → §三 第 4 步分类表直接归 P0。
- **修复可作为跨 R 级的举证理由**：正常情况下跨 R3（major 跳、换载体）要独立专项 + EOL 全线证据；**漏洞修复构成第二类正当理由**——如需跨 R3 紧急升级消洞，走 R3 专项但**验证面不降**：策略等价性验证 + check.sh 全链一个不能少（漏洞的紧迫性改变「该不该动」，不改变「怎么验」）。
- 修复路径被 upstream 卡死时（传递依赖的洞、上游钉死版本线）：**登记待决并入 R4 解锁条件**（首跑实例：zip 4.6.1 六洞[1 critical + 2 high]，修复线 ≥9.0.0 被 tauri-plugin-updater 2.12.0 的 `zip = "4"` 钉死——与 tauri 2.12+ / single-instance 2.5 的既有 R4 待决线同栈，登记随 §1.3 的 R4 待决项走）。
- **该待决项已闭环（T D.9，2026-12-18，LED-003）**：`tauri-plugin-updater ~2.14` → 2.14.1 依赖 `zip ^9`，锁内 zip 4.6.1 → **9.9.0**（六条修复线均 ≤9.9.0 覆盖，其中 RUSTSEC-2026-0548 要求 ≥9.0.5），`cargo audit --no-fetch` 复扫 **exit 0 / 零漏洞 / 六条 advisory 零命中**，允许警告 14 → 7。**警告集合的准确构成（逐块核对，别再概括成「zbus 旧线离树」）**：收尾 7 条是收前 14 条的**真子集**——跨线未引入任何新 advisory/警告；真正离树的是另外七条（`proc-macro-error` 1.0.4 + `unic-*` 五件 0.9.0，均 unmaintained；**外加 `glib` 0.18.5 的 unsound RUSTSEC-2024-0429**，随 GTK/WebKitGTK 0.18 → 0.19 线离树，故本轮同时清掉一条 unsound 告警）；而 `zbus`/`zvariant` 系是**整组留存**——`zbus_names` 3.0.0 与 4.3.5、`zvariant` 4.2.0 与 5.15.1、`zvariant_derive` 4.2.0 与 5.15.1（六条）+ `chrono` 0.4.45（第七条）。归属分两条链、只有一半经 tauri：3.0.0 / 4.2.0 / 4.2.0 经 **rfd 0.14.1 → ashpd 0.8.2 → zbus 4.4.0**（根目录选择器那条，本轮未动），4.3.5 / 5.15.1 / 5.15.1 经 **tauri-plugin-single-instance 2.5.5 → zbus 5.19.0**。修复经 R4 跨线（updater 2.12 → 2.14，随 tauri 2.13 同轮）落地，验证面不降：`./scripts/check.sh` 9/9 + `cargo metadata --locked` + 双侧 audit。证据：`phases/evidence/docs-governance/tauri-213/`（audit-before.txt / audit-after.txt / pnpm-audit-after.txt / check 日志）。
- **unmaintained 类 warning ≠ 漏洞**：cargo audit 的 unmaintained 警告（chrono / proc-macro-error / unic 系 / zvariant 系等）登记为 P1/P3 巡检观察项，不按 P0 处置——「上游不维护」是 EOL 信号，归 §1.2/§1.1 的既有通道。

### 7.4 首跑事实（dep-governance-v2，2026-12-17）

cargo audit **重试成功**（0.21.2 工具损坏已随 0.22.1 消解；advisory-db 正常解析）——结果非零：**zip 4.6.1 六洞**（RUSTSEC-2026-0369 critical 9.1 / 0367 7.3 / 0429 7.5 / 0545 6.5 / 0368 / 0548），全部经由 tauri-plugin-updater 引入、修复线被 upstream 钉死 → **P0 登记待决**（与 R4 同栈，见 §7.3 与证据 vuln-round.txt）。pnpm audit 零漏洞（与 dep-inspection-r1 一致）。上一轮（dep-inspection-r1）cargo audit 损坏时降级为「构建日志零 deprecated 警告 + registry 逐包探测」双源交叉——**该降级只能证 P1=0，证不了 P0**（deprecated 与漏洞是两类信号）；本轮真实跑通后 zip 六洞浮出，正是「vuln lane 必须轮轮真实跑、缺一轮就缺一块证据」的实证。

**闭环（T D.9，2026-12-18）**：同六条 advisory 在 `zip 9.9.0` 下全部消失，`cargo audit --no-fetch` 退出码 0、扫描 644 个依赖、允许警告 7 条（全为 unmaintained，无 high/critical）；`pnpm audit` 仍零漏洞。前后对比如 §7.3 末条，原始输出见证据目录的 `audit-before.txt` / `audit-after.txt`。

## 八、Gradle 侧（gen/android）依赖治理范围扩展（R13 裁决登记）

> 登记于 Phase 6 T 6.0（2026-12-21，多端实现治理前置任务，仓库外档案库 `phases/design/phase-6-rulings.md` §八）。**R13 是 Phase 6 阶段包（phase-6-multi-device.md §七 风险表 / §六 待决策）的编号，不是本规范 §二 R1–R4 升级决策分级的新梯级**——R1–R4 分级仅约束 cargo / npm 侧（lock + manifest 权威面），本节把治理边界扩展到第三包管理器（Gradle）。

**背景**：Tauri mobile（Android 臂）经 `tauri android init` 生成 `src-tauri/gen/android` Gradle 工程，其依赖（Gradle 插件 / AGP / Kotlin 标准库 / androidx 系等）**不在 Cargo.lock / pnpm-lock.yaml 治理范围内**——§一 三源检测与 §二 R1–R4 均触及不到，构成治理盲区（R13 登记的原始风险；`gen/android` 机制【观察】，CLI 子命令【推断，T 6.2 首跑核对】）。

**裁决内容**：

1. **治理范围扩展**：`gen/android` 的 Gradle 侧依赖纳入本规范治理范围（登记 / 验证 / 证据三件套），但**不并入 R1–R4 梯级**——Gradle 侧无「lock 与 manifest 同提交」的等价物（Tauri 生成模板的默认 pins 或 `gradle/libs.versions.toml` 版本目录即基线），版本变更按「新基线登记 + 全链验证」处理，不套用 R 级触发条件。
2. **版本钉住**：以 Tauri 生成工程时的模板默认版本为基线钉住；任何版本变更（AGP / Kotlin / androidx 系 / Gradle 发行版）须逐项登记（组件名 / 前后版本 / 动机 / 出处），与 §4.1 证据表同构。
3. **验证策略**：每次 Gradle 侧依赖变更的验证面 = 移动构建链（android build 等价命令）成功 + **桌面 `./scripts/check.sh` 9/9 不降面**（Gradle 面变更不得影响桌面编译面——cfg 门隔离下的回归基线）。
4. **证据表登记**：§4.1 依赖治理证据表新增 Gradle 行（动作 / 组件 / 前后版本 / 验证方式 / 结果）；无变更的巡检轮登记「Gradle 面：无变更（生成模板基线未动）」。
5. **零 Gradle 依赖基线（多窗口默认不启用）**：Phase 6 裁决多窗口（Android Activity Embedding / iPad UIScene）**默认不启用**（阶段包 D9 默认值采纳）——`androidx.window` 等多窗口依赖**不进门**；gen/android 生成时的固有依赖之外，任何新增 Gradle 依赖（如 MediaStore 导出、前台服务等场景触发）须先走 §6.1 三级选型的等价评估 + D1「自定义原生代码最小化」裁决（每处设计评审 + 红线合规论证）。

**首跑状态（2026-12-22 T 6.2 回填）**：`tauri android init` 已执行（Tauri CLI 2.13.1， `--ci --skip-targets-install`），`src-tauri/gen/android` 入库（`.gitignore` 只忽略 `src-tauri/gen/schemas/` 等每次构建重写的产物）。生成的模板基线如下（`gen/android/{build.gradle.kts, app/build.gradle.kts, buildSrc/build.gradle.kts, gradle/wrapper/gradle-wrapper.properties}` 可直接核对；证据 `phases/evidence/multi-device/6a/t6-2/`）：

| 组件 | 模板基线（Tauri CLI 2.13.1 生成） | 本仓钉住值 | 说明 |
|------|------|------|------|
| Gradle 发行版（wrapper） | 9.9.2（`gradle-9.9.2-bin.zip`） | 同模板 | 受限网络机器按 contributing「受限网络开发机」附录预置 |
| Android Gradle Plugin | `com.android.tools.build:gradle:9.5.2` | 同模板 | buildscript classpath 与 `buildSrc` compileOnly 两处同值 |
| Kotlin Gradle Plugin | `org.jetbrains.kotlin:kotlin-gradle-plugin:2.2.10` | 同模板 | buildSrc 的 `kotlin-dsl` 另经 Gradle 内嵌 Kotlin 解析 kotlin-reflect 2.4.21——Gradle 自身传递依赖，非本仓 pin |
| compileSdk / targetSdk | 37 / 37 | **36 / 36** | 本机 SDK 只有 android-36 / 36.1 平台包（android-37 不可经本网络获取）；37 升级须经发布阶梯（T 6.5），届时回填本行 |
| minSdk | 24 | 同模板 | 候选值维持；与 D8（旧 WebView 降级）联动的 minSdk 裁决归 T 6.3 / 6.5 |
| NDK（`ndkVersion`） | 模板未设 | **`30.0.16248370`（r30 LTS）** | Tauri CLI 从 `NDK_HOME` 读同一版本；Rust Android target 用它交叉链接 |
| androidx 系 | webkit 1.14.0 / appcompat 1.7.1 / activity-ktx 1.10.1 / material 1.12.0 / lifecycle-process 2.10.0 | 同模板 | `androidx.window` 不进门（D9 默认不启用多窗口） |
| 测试依赖 | junit 4.13.2 / androidx.test.ext junit 1.1.4 / espresso-core 3.5.0 | 同模板 | — |

**T 6.2 对模板的改动（仅必要项，逐项登记）**：① `ndkVersion` 钉 30.0.16248370；② compileSdk / targetSdk 37→36（上表）；③ release 签名配置读环境变量（`LUMICATCH_ANDROID_KEYSTORE_PATH` / `..._PASSWORD` / `..._KEY_ALIAS` / `..._KEY_PASSWORD`），任一缺失则 release 保持未签名——keystore 与口令不入库；④ CLI 在 Windows 写出的 CRLF 按模板 `.editorconfig`（`end_of_line = lf`）归一为 LF（入库的 24 个文本文件逐一核对均为 LF）；⑤ `buildToolsVersion` 钉本机已装的 `36.1.0`（AGP 9.5.x 默认 36.0.0，受限网络不能自动下载——与 contributing 附录第 5 条配套）；⑥ `androidResources.ignoreAssetsPattern` 重述 aapt 默认值但去掉 `<dir>_*` 一项——Tauri 把 `../sign_config.toml` 资源映射到 `assets/_up_/`，而 aapt 默认忽略一切下划线开头的目录，不改则盐文件静默不进 APK（Tauri CLI 2.13.1 未覆盖该模式）；⑦ `buildSrc/.../BuildTask.kt`——模板的 `runTauriCli` 以 CLI 写入的**本机 tauri 可执行路径**直调（Windows 上按 CLI 探测结果写入绝对路径，跨机不可复现），本仓改为 `npm run -- tauri android android-studio-script` 经 npm script 调用并对 Windows 扩展名（.exe/.cmd/.bat）做回退——机器路径零入库（F-2 登记于 Phase 6 T 6.3，2026-12-22 补录）；⑧ `app/.gitignore` 新增 `/src/main/assets/` 忽略项——`tauri android build` 在构建时把 bundle.resources（含 `sign_config.toml` 的 `_up_/` 映射）与合并后的 `tauri.conf.json` 暂存进 `src/main/assets/`（模板原有行只忽略其中的 `tauri.conf.json` 一项；T 6.2 起整个目录按「构建期暂存、永不入库」处理，与 `/src/main/jniLibs/**/*.so` 同一纪律——F-2 登记补录）。其余与模板字节一致（`git diff` 不适用于生成物——以模板版本号与本表为基线）。

**首跑验证面（本裁决第 3 条）**：移动构建链——debug APK（x86_64 模拟器）与 release APK/AAB 签名构建通过；桌面 `./scripts/check.sh` 9/9 不降面（Gradle 面变更零桌面影响：桌面编译面不含 Cargo target 门之外的任何改动）。**验证记录**见 contributing「移动构建（Android 臂）」与档案库证据目录。同构适用 gen/apple（iOS 臂，6b 开工时按 `tauri ios init` 实际模板回填）。

---

本规范的先例与证据链：[CHANGELOG.md](../../CHANGELOG.md) DEP-B 四条（npm 区间内升级 / ESLint v10 deprecated 消警 / cargo MSRV 内升级 / 基线 lint 债务）与「Dependency-governance first inspection, R1 refresh」巡检条目（零增删包口径双先例与 .npmrc 代理通道事实的出处）；工具与流程红线：[AGENTS.md](../../AGENTS.md)；前置环境：[contributing.zh-CN.md](../contributing/contributing.zh-CN.md) 前置依赖表（含移动构建工具链基线）；§六/§七 首跑证据：phases/evidence/docs-governance/dep-governance-v2/（minimal-deps-audit.md / vuln-round.txt）；§八 R13 裁决登记：Phase 6 T 6.0（仓库外档案库 phases/design/phase-6-rulings.md，2026-12-21 预登记）。
