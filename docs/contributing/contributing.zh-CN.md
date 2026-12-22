# 拾光贡献指南

> 本规范供人类开发者和 AI Agent 共同遵守。AI Agent 还应先阅读 [AGENTS.md](../../AGENTS.md)。

---

## 目录

1. [如何贡献](#如何贡献)
2. [开发环境搭建](#开发环境搭建)
3. [仓库结构](#仓库结构)
4. [分支管理与 Worktree 隔离](#分支管理与-worktree-隔离)
5. [提交规范](#提交规范)
6. [代码规范](#代码规范)
7. [提交前检查](#提交前检查)
8. [Pull Request 流程](#pull-request-流程)
9. [版本管理与发布](#版本管理与发布)
10. [文档规范](#文档规范)
11. [AI Agent 协作规范](#ai-agent-协作规范)
12. [测试规范](#测试规范)
13. [审查方法论](#审查方法论)

---

## 如何贡献

### 报告问题

- 通过 Issue 提交问题报告
- 标题用简短的中文或英文描述问题
- 正文包含：复现步骤、预期行为、实际行为、环境信息（OS、版本）

**缺陷登记落点与离线降级（issue ledger）**：用户报告或交叉审查发现的缺陷，闭环前必须登记 Issue 并记录进 CHANGELOG（AGENTS.md 红线：仅口头闭环被禁止）。Issue 以 **CodeHub** 为权威登记点；本机无法访问 CodeHub 时，按离线降级路径先登记到仓库外缺陷台账 `phases/evidence/issue-ledger.md`（每缺陷一条：标题、来源、CHANGELOG 引用、离线登记日期、CodeHub 编号占位、状态），网络恢复后在 CodeHub 补登记并回填编号至台账条目。台账条目未回迁前，对应缺陷不得标记为已关闭；「pending 无台账」与「仅口头闭环」同样被禁止。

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
| Rust | stable (1.98.0+, pinned via rust-toolchain.toml) | 核心引擎 |
| Node.js | 22+ | UI 层构建 |
| pnpm | 10+ (recommend 10.28.2 via Corepack) | UI 层依赖管理 |
| Git | 2.20+ | 版本控制 |

**移动构建工具链（Tauri mobile，Android 臂；构建环境依赖，非仓库依赖）**——Phase 6 T 6.0 治理登记（2026-12-21），出处 [Tauri v2 官方 prerequisites](https://v2.tauri.app/start/prerequisites/)（阶段包【观察】采信；组件要求以官方文档为准，下表基线为本仓库登记口径）：

| 组件 | 基线 | 用途 | Windows 开发机实证状态（2026-12-22，T 6.2 首跑实证） |
|------|------|------|------|
| JDK | 21（LTS） | Android Gradle 构建 | ✅ 已装：`JAVA_HOME=D:\DevOps\HUAWEI\jdk-21.0.6`（`java -version` 实测 21.0.6 LTS） |
| Android SDK | `ANDROID_HOME` 指向 SDK 根 | Android 构建 / 模拟器 | ✅ 已装：`D:\DevOps\IDE\Android\Sdk`——platform-tools、emulator、platforms（android-36、android-36.1）、build-tools（36.1.0、37.0.0）、system-images 齐备 |
| Android NDK（Side by side） | **r30 LTS `30.0.16248370`**（装后设 `NDK_HOME`；`src-tauri/gen/android/app/build.gradle.kts` 的 `ndkVersion` 钉同一字符串） | Rust Android target 交叉链接（clang 包装器 + sysroot） | ✅ 已装：`D:\DevOps\IDE\Android\Sdk\ndk\30.0.16248370`（官方 SHA1 校验通过）。`NDK_HOME` 已 `setx` 持久化——**已开着的 shell 不会继承，每条构建命令前显式 `export NDK_HOME=...`**（缺失时 Tauri CLI 也会自行扫描 `$ANDROID_HOME/ndk`，给出同一版本的 "Using installed NDK"） |
| rustup Android targets | `aarch64-linux-android` / `armv7-linux-androideabi` / `i686-linux-android` / `x86_64-linux-android` 四 target | Rust 交叉编译 | ✅ 四 target 已装（`rustup target list --installed` 实测） |
| Android 平台包 | `platforms;android-36`（`compileSdk = 36`） | AGP 编译 | ✅ 已装 android-36 / android-36.1。Tauri CLI 2.13.1 模板默认 `compileSdk = 37`，本仓钉 36——37 平台包须经发布阶梯才升级（dependency-governance §八 基线行） |
| Gradle 发行版 | wrapper `gradle-9.9.2-bin.zip`（`gen/android/gradle/wrapper/gradle-wrapper.properties`） | Android 工程 | ✅ 首跑经镜像预置到 `$GRADLE_USER_HOME/wrapper/dists/`（`services.gradle.org` 现重定向到 GitHub，本机不可达——见下文「受限网络开发机」附录） |
| cmdline-tools（sdkmanager / avdmanager） | 可选 | 自动装 SDK 组件 / 建 AVD | ⚠️ 本机未装：AVD 按手写口径创建——`%ANDROID_SDK_HOME%\avd\<name>.avd\config.ini` + `<name>.ini`，`image.sysdir.1` 指向 system-images 下的镜像目录、`abi.type=x86_64`（本机 `ANDROID_SDK_HOME=D:\DevOps\IDE\Android\.android`，即 AVD 根目录） |

> 定位说明：上述组件是**构建环境依赖**（开发机/CI 侧），不是仓库依赖——不进 Cargo.lock / pnpm-lock.yaml 治理面（Gradle 侧 `gen/android` 的治理范围扩展见 [dependency-governance.md](../explanation/dependency-governance.md) §八 R13 裁决）。`./scripts/check.sh` 九步桌面语义不变，移动构建步骤（`tauri android init/dev/build`）独立登记于 Phase 6 发布阶梯移动扩展裁决（T 6.5，未开工不预设）。iOS 臂（Xcode / Cocoapods / rustup 三 iOS target）硬依赖 macOS，本 Windows 开发机不适用——6b 开工时按官方 prerequisites 补登记。

### 移动构建（Android 臂）

`src-tauri/gen/android` 是 `tauri android init`（Tauri CLI 2.13.1）生成的 Gradle 工程，**已入库**——它是构建链的一部分（`.gitignore` 只忽略 `src-tauri/gen/schemas/` 等每次构建重写的产物）。日常只需 `tauri android build`；**不要重跑 `init`**（会覆盖 `app/build.gradle.kts` 里钉住的 NDK / SDK / 签名配置）。

```bash
# 每条命令显式导出：setx 的变量不一定被当前 shell 继承。占位符为本机
# 安装位置（实机路径按上表「Windows 开发机实证状态」列核对——F-3：
# 配方不携带具体机器路径，实证值归证据列）
export ANDROID_HOME='<your-android-sdk-root>'
export NDK_HOME="$ANDROID_HOME/ndk/30.0.16248370"   # 缺失时 Tauri CLI 报 NDK 诊断（FR-MD-02-H3 敌意态）
export JAVA_HOME='<your-jdk-21-home>'               # 不带末尾反斜杠
npx tauri android build --debug --apk --target x86_64   # 模拟器冒烟用 debug APK（x86_64 ABI）
npx tauri android build --apk --aab                     # release APK + AAB（全部四 ABI）
```

- **产物**：`src-tauri/gen/android/app/build/outputs/apk/**` 与 `bundle/**`；制品命名 / 体积线 / release 禁词由 `scripts/check-artifact.mjs` 规则 6 断言，桌面 `dist/` 的零移动残留由规则 5 断言，桌面专属插件的 Android 编译面由规则 7 断言。
- **前端输出目录**：Android 构建时 Tauri CLI 注入 `TAURI_ENV_PLATFORM=android`，`vite.config.ts` 据此把前端输出到 `dist-mobile/`（T 6.1 的平台变体机制），`src-tauri/tauri.android.conf.json` 的 `build.frontendDist` 指向它——桌面 `dist/` 与桌面制品因此零移动残留。
- **签名（release-process 秘密规则）**：release 签名输入只从环境读取，仓库里没有任何 keystore / 口令——`LUMICATCH_ANDROID_KEYSTORE_PATH`（keystore 文件绝对路径）、`LUMICATCH_ANDROID_KEYSTORE_PASSWORD`、`LUMICATCH_ANDROID_KEY_ALIAS`、`LUMICATCH_ANDROID_KEY_PASSWORD`；任一缺失时 release 产物保持未签名（`app-*-release-unsigned.apk/.aab`），绝不静默用磁盘上顺手找到的 key 签名。keystore 不放在仓库目录内（`.gitignore` 另有 `*.jks` / `*.keystore` 兜底）。
- **`bundle.targets` 不含 apk/aab**：Tauri 配置 schema 拒绝这两个值（CLI 报 `is not valid under any of the schemas listed in the 'anyOf' keyword`）——APK/AAB 由 `--apk` / `--aab` 标志选择，`bundle.targets` 保持纯桌面语义（Windows `nsis` / macOS `dmg`）。
- **Windows GNU 工具链主机**：`src-tauri/Cargo.toml` 的 lib 同时声明 `rlib` / `staticlib` / `cdylib`（iOS / Android 壳需要后两者）。windows-gnu 上 cdylib 的导出表会撞 binutils 的 65535 上限（`export ordinal too large`），`src-tauri/build.rs` 以 `cargo:rustc-cdylib-link-arg=-Wl,--exclude-all-symbols` 只对主机的 cdylib 链接放行；桌面 `lumicatch.exe` 的链接不受影响。
- **`tauri android build -- <args>` 的尾随参数是传给 cargo 的**（不是 Gradle）——Gradle 侧的参数 / 代理走 `GRADLE_OPTS` 环境变量（见下文附录）。
- **敌意态诊断（FR-MD-02-H3，2026-12-22 实测）**：`NDK_HOME` 未设时 Tauri CLI 会扫描 `$ANDROID_HOME/ndk/` 下**任意**带 `source.properties` 的子目录（目录名不重要，改名藏不住）；只有整个目录都为空时才在 **1.3 秒内**失败且不进入 cargo / Gradle、不产出任何半成品，报错为 `failed to ensure Android environment: Skipping Android Studio command line tools installation. Please go through the manual setup process described in the documentation: https://tauri.app/start/prerequisites/#android`。该信息**不点名缺失组件**（本机无 sdkmanager，CLI 无法自动补装，只能指向前置文档）——看到它就对照上表逐项核对（先看 NDK，再看 `NDK_HOME` 指向的版本是否与 `app/build.gradle.kts` 的 `ndkVersion` 一致）。日志：档案库证据目录 `android-build-hostile-ndk-missing.log`。
- **Capability 按平台拆分**：`src-tauri/capabilities/default.json` 只授 `core:default`；`mobile.json` 以 `"platforms": ["android", "iOS"]` 只在移动平台生效，授出 `notification:allow-is-permission-granted` 一项——`tauri-plugin-notification` 自带的 `init-iife.js` 在页面启动时会查询一次权限状态，Windows 上从不注册该插件所以从未暴露这个缺口，Android 上则会在控制台留下 `notification.is_permission_granted not allowed`。tauri-build 2.8.0 对 `platforms` 不含当前目标的 capability 跳过校验（`acl.rs` `validate_capabilities`），所以 Windows 主机构建不受该文件影响。**拼写以工具链为准**：解析器只接受 `linux` / `windows` / `macOS` / `android` / `iOS`（官方 "Capabilities for Different Windows and Platforms" 页写的是全小写 `ios`，照抄会得到 `unknown variant 'ios'` 的构建失败）。

### 受限网络开发机：Gradle 镜像与代理（机器级配置，非仓库配置）

适用：开发机无法访问 Google Maven（`dl.google.com` 限速到不可用、`maven.google.com` 被封）与 GitHub，且 `$GRADLE_USER_HOME/gradle.properties` 里配置的代理已失效。**仓库代码零改动**——`gen/android` 保持 Tauri 模板的 `google()` / `mavenCentral()` / `gradlePluginPortal()`，正常网络的机器直接可用；受限机器按下述三步在本机配置（2026-12-22 T 6.2 实测：Tauri CLI 2.13.1 模板 / AGP 9.5.2 / Gradle 9.9.2）：

1. **仓库镜像改写（init 脚本）**：在 `$GRADLE_USER_HOME/init.d/` 放一个 Gradle init 脚本，用 `gradle.beforeProject` / `gradle.settingsEvaluated` 把指向 Google Maven（`https://dl.google.com/dl/android/maven2`、`https://maven.google.com`）与 Plugin Portal（`https://plugins.gradle.org/m2`）的仓库**原位**改写到阿里云镜像（`https://maven.aliyun.com/repository/google`、`.../repository/gradle-plugin`）；Maven Central（`repo.maven.apache.org`）可达且保持权威，不改写。脚本只改 URL、不改仓库身份与顺序；删除该文件即退出。
2. **代理覆盖**：`gradle.properties` 的 `systemProp.*.proxyHost` 指向失效代理时，每次构建用命令行系统属性覆盖（`-D` 优先级高于 `systemProp.*`，并同样传给下载发行版的 wrapper JVM）。Tauri CLI 调用 gradlew 时不经手 Gradle 参数，用环境变量最省事：`export GRADLE_OPTS="-Dhttp.proxyHost=<可用代理> -Dhttp.proxyPort=<端口> -Dhttps.proxyHost=<可用代理> -Dhttps.proxyPort=<端口>"`。
3. **Gradle 发行版预置**：`services.gradle.org/distributions/` 现重定向到 GitHub releases（受限机器不可达）。从可达镜像（华为云 / 腾讯云的 `gradle/` 目录）下载 `gradle-wrapper.properties` 指定的**同一** zip（核对大小与 sha256），放进 `$GRADLE_USER_HOME/wrapper/dists/gradle-<版本>-bin/<哈希>/`（哈希目录由 wrapper 首次尝试时自动创建），解压后 `touch gradle-<版本>-bin.zip.ok`，wrapper 即直接使用、不再下载。
4. **手工解压的 NDK 需补 `package.xml`**：从官方 zip 解压（而非 sdkmanager 安装）的 NDK 只有 `source.properties`，AGP 的 SDK 仓库管理器不认它是已安装包，会向 dl.google.com 拉远程清单并长时间停在 "Still waiting for package manifests to be fetched remotely."。按 SDK 内其他包（如 `build-tools/<ver>/package.xml`）的同一格式为 `ndk/<ver>/` 补一份 `package.xml`（`localPackage path="ndk;<ver>"` + `revision`，type-details 用 `genericDetailsType`），AGP 即按 `ndkVersion` 命中。
5. **build-tools 版本对齐**：AGP 9.5.x 默认 build-tools 36.0.0；Tauri 的 Android 库模块（registry 内的 `tauri/mobile/android` 与各插件 `android/` 库）不设 `buildToolsVersion`，仓库里的 `app/build.gradle.kts` 则钉了本机已装的 `36.1.0`。库模块文件不可编辑，故在同一个 init 脚本里加一条策略：`LUMICATCH_ANDROID_BUILD_TOOLS=<已装版本>` 把未显式钉住的 Android 模块统一钉到该版本（显式设置者不受影响）。

本机实际生效的 init 脚本与环境变量脚本归档：`phases/evidence/multi-device/6a/t6-2/`（`lumicatch-restricted-network-mirrors.gradle`、`android-build-env.sh`）。

### 初始化

```bash
git clone <repo-url>
cd Lumi
pnpm install
./scripts/dev.sh
```

Windows 原生 PowerShell（无 Git Bash）时，`scripts/` 下每个 `.sh` 都有同名 `.ps1`（`check.ps1` / `dev.ps1` / `build.ps1` / `check-i18n.ps1`，兼容 Windows PowerShell 5.1 与 PowerShell 7）：

```powershell
npx -y pnpm@10.28.2 install   # pnpm 11 在 Node 25 上有 fetch 缺陷时用此回退
./scripts/dev.ps1
```

---

## 仓库结构

| 路径 | 说明 |
|------|------|
| `src-tauri/` | Tauri Rust 核心引擎（签名、存储、平台插件） |
| `src/` | React UI 层 |
| `docs/` | Diátaxis 文档 |
| `sign_config.toml` | 签名盐值与平台参数配置（外部化，换盐改这里） |
| `scripts/` | 封装脚本（check/dev/build） |

详细的 `src-tauri/` 目录规划见 [架构总览](../explanation/architecture.md)。

---

## 分支管理与 Worktree 隔离

### 分支模型

| 分支前缀 | 用途 | 命名规则 | 示例 |
|----------|------|----------|------|
| `main` | 生产分支 | — | `main` |
| `feature/` | 新功能 | `feature/<kebab-case-desc>` | `feature/sign-engine` |
| `fix/` | Bug 修复 | `fix/<kebab-case-desc>` | `fix/cookie-validation` |
| `docs/` | 文档 | `docs/<kebab-case-desc>` | `docs/architecture` |
| `refactor/` | 重构 | `refactor/<kebab-case-desc>` | `refactor/queue-manager` |
| `chore/` | 杂项 | `chore/<kebab-case-desc>` | `chore/update-deps` |

### Worktree 隔离规范

并行开发使用 Git Worktree 隔离，避免分支间互相切换干扰：

```bash
# 创建 worktree（基于特性分支）
git worktree add .worktrees/sign-engine feature/sign-engine

# 在 worktree 中开发
cd .worktrees/sign-engine
# ... 开发、提交 ...

# 开发完成后合入特性分支并推送
git push origin feature/sign-engine

# 清理 worktree
cd ..
git worktree remove .worktrees/sign-engine
```

**Worktree 规则**：

| 规则 | 说明 |
|------|------|
| 目录位置 | `.worktrees/` 目录下，不在其他路径创建 |
| 命名 | 使用特性分支名（kebab-case），**不带日期时间** |
| 隔离 | 不同 worktree 不互相切换分支 |
| 清理 | 合并后 `git worktree remove`（连带构建产物）；残留元数据用 `git worktree prune` |
| 复用 | 非并行开发可复用同一 worktree 目录 |

**清理顺序（构建产物才是占盘大头）**：`src-tauri/target` 单目录即 GB 级（主仓实测 36G），只删 worktree 目录回收不了多少——先删 target 再移除 worktree：

```bash
du -sh .worktrees/*/src-tauri/target                  # 巡检：谁还压着盘
./scripts/clean-worktrees.sh                          # 报告；默认 dry-run，不删任何东西
./scripts/clean-worktrees.sh --targets --only <name>  # 只删该 worktree 的 target
```

`--targets` 默认作用于**全部**干净 worktree——并行开发时可能清掉同辈正在用的 target，建议用 `--only <name>`（匹配 `.worktrees/` 目录名或分支名）限定；不带 `--only` 时会先列出目标并要求二次确认（非交互加 `--yes`）。

### 共享编译缓存（sccache，可选）

每个 worktree 各建一份 target 是重复劳动；sccache 提供跨 worktree 共用的内容寻址缓存（本仓 `[profile.dev] incremental = true`，incremental 的 crate 不进缓存，收益主要来自依赖 crate；全量缓存需 `CARGO_INCREMENTAL=0`，代价是放弃增量构建）。

```bash
cargo install sccache           # 一次性安装；本机已在 PATH
export RUSTC_WRAPPER=sccache    # 或交给下面的脚本自动探测
```

- `scripts/{check,dev,build}.{sh,ps1}` 自动探测：`RUSTC_WRAPPER` 未设且 `sccache` 在 PATH 时启用并打印 `==> [sccache] ...` 自证；未安装则整块跳过，**无硬依赖**（构建行为不变）。
- 显式禁用（排障）：`LUMICATCH_NO_SCCACHE=1`；想控盘：`export SCCACHE_DIR=<专用盘位>`，`sccache --show-stats` 看命中率与占用。
- 本机 sccache 0.17.0 与 rustc 1.98 兼容实测通过（2026-12-18）——包装构建不失败，缓存按内容寻址。
- **排障注记（2026-12-18 实测）**：偶见 `clippy-driver` 以 `0xC0000409`（STATUS_STACK_BUFFER_OVERRUN）或 `memory allocation of N bytes failed`（OOM）中断，随后 `target/debug/deps` 留下 0 字节 `.rmeta`，下一次构建报 `E0462/E0463`——这是**环境瞬态**（内存压力 / 包装层与缓存的交互），不是代码错误。处置顺序：① `LUMICATCH_NO_SCCACHE=1` 重跑；② 清 `src-tauri/target/debug/incremental` 并删 0 字节 `*.rmeta`；③ 仍失败则清 `target` 重建（`CARGO_BUILD_JOBS=1` 降低并发内存峰值）。判定标准仍以**完整链跑绿**为准，单个步骤的瞬态红不算结论。

### 公共分支

系列并行需求使用**公共分支**作为各 worktree 的公共基座：

```
main
 └── feature/infrastructure（公共分支）
      ├── .worktrees/config-bootstrap → feature/config-bootstrap
      ├── .worktrees/tray-system     → feature/tray-system
      └── .worktrees/logging          → feature/logging
```

- 各 worktree 基于公共分支的最新进展开始
- 开发完成后合入公共分支并推送，以便其他并行任务能看到成果
- 公共分支最终合入 `main`

### 合并策略

1. **所有变更通过 PR 合入 `main`**，禁止直接推送
2. **使用 Squash Merge**，保持 `main` 历史线性
3. **合并前 fetch**：`git fetch origin && git rebase origin/main`
4. **合并后内容断言（必做）**：Squash 合并只保证结果能跑，不保证分支内容全部进入——合入后立即执行三点断言，将分支真正引入的变更与合入点比对：
   ```bash
   mb=$(git merge-base main <branch>)
   git diff <squash-commit> <branch> -- $(git diff --name-only $mb..<branch>)   # 应为 0
   ```
   非零差异必须逐条归类（基点演进 / 有意整合 / 丢失），有意整合须写入合入提交的 message。
5. **合并后归档分支**：为分支打 `merged/<里程碑>/<任务>` 注释标签（message 记录合入点与整合差异），推送标签后**删除远程与本地分支**。追溯由标签与 squash 提交 message 承担，不留内容与 main 分叉的僵尸远程分支。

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
| `core` | 核心引擎（调度、限速、重试） |
| `sign` | 签名引擎 |
| `douyin` | 抖音平台插件 |
| `tiktok` | TikTok 平台插件 |
| `wechat` | 视频号平台插件 |
| `storage` | SQLite / Manifest / 文件管理 |
| `account` | 账号管理 |
| `ui` | UI 层 |
| `app` | 应用壳层（启动序列、日志引导、托盘、数据目录解析） |
| `tests` | 集成测试与端到端测试套件（`src-tauri/tests/`） |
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
| 日志 | `tracing` crate（span + structured logging），不用 `println!` |
| 并发控制 | tokio `Semaphore`（支持运行时 `add_permits` 动态调整） |
| HTTP | `reqwest`（async） |
| 文件 I/O | `tokio::fs`（async） |
| 日志脱敏 | Cookie/Token 走 `redact` 过滤，不输出明文 |
| Clippy | 零告警（`-D warnings`） |
| 格式化 | `cargo fmt` |

### 日志规范

| 规则 | 说明 |
|------|------|
| 分级 | DEBUG / INFO / WARN / ERROR 四级 |
| 输出 | 同时输出到文件和 console（开发模式） |
| 文件归档 | 按日期滚动，存放在 `logs/` 目录 |
| 自动清理 | 默认保留 30 天，用户可配置 |
| 敏感信息 | Cookie/Token 自动脱敏（`[REDACTED]`） |
| Span | 使用 `#[instrument]` 标注函数 span，携带 task_id/item_id 上下文 |
| UI 层 | 每个路由必须有 `errorElement`（React Error Boundary）；不裸 `console.error`；新增页面 PR 必须附一个"坏 payload 不白屏"的组件测试（`*.test.tsx`） |
| crash 日志 | 有大小上限和自动轮转，不无限增长 |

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
./scripts/check.sh          # bash（Git Bash / Linux / macOS）
./scripts/check.ps1         # Windows PowerShell（5.1 与 7 均可）
```

脚本先做 preflight（cargo / pnpm / node / node_modules 可用性检测，依赖缺失时报错并给出安装指引），然后按固定顺序执行九步：`cargo fmt --check` → `cargo clippy --all-targets -- -D warnings` → `cargo test` → `cargo build` → `pnpm lint`（eslint .）→ `pnpm build`（tsc -b && vite build）→ `pnpm test`（vitest run）→ i18n 门禁（bash 调 `check-i18n.sh`、PowerShell 调 `check-i18n.ps1`，二者都转发到 `check-i18n.mjs`）→ 制品禁词门禁（`check-artifact.sh`）。`.ps1` 与 `.sh` 行为一一对应，修改检查链时两套入口须同步更新。

每一步输出 pass/fail 与耗时摘要，任一步失败即以非零退出码中止。拆分命令写在脚本头注释中，可单独执行。前端 lint（`pnpm lint`）已纳入链中第 5 步；格式检查（`pnpm format:check`）尚未纳入链中，提交前请自行执行。check.sh 全绿是最低门槛，不是修复证明——详见 [AGENTS.md](../../AGENTS.md) "Verification evidence" 小节。

**低内存窗口（os error 1455）**：本机虚拟内存提交上限约 43 GB（页面文件约 11.5 GB）时，cargo 全并行编译/测试（约 12 个 rustc 并行 mmap 大体积 rlib）可能触发 `页面文件太小 (os error 1455)` 崩溃——已在 cargo test 与 cargo clippy 两次实测（progress-2026-12-17 审计 §三；v1.0.0 L1 attempt1）。检查链对 clippy / test / build 三个 cargo 步内置一次性自动降并行重试：失败输出含 `os error 1455` 指纹时自动以 `CARGO_BUILD_JOBS=2` 重跑一次并在输出标注；指纹不命中或重跑仍失败即按原判定中止。根治方式是调大页面文件（用户侧系统设置）。其余环境性失败（如杀毒软件瞬时文件锁 `os error 5`）**不做**自动重试：先按特征判读是否环境性（PermissionDenied 类、仅单次出现、集中在文件移动/创建类测试），失败输出存档（attempt 日志）后原样重跑；同一失败两次以上复现即按真实缺陷处理（登记台账并走缺陷流程）。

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

## 版本管理与发布

> AI Agent 自主发布的触发判据（应发布 / 可发布 / 禁止发布三分法）、发布阶梯 L1–L6、发布证据表、中止与回退规则，见 [版本管理与发布流程](../explanation/release-process.md) 的「自主发布治理」章节——**默认不发布，举证责任在发布侧**，无证据 = 未发布。

### 语义化版本

遵循 [SemVer](https://semver.org/) 规范：`MAJOR.MINOR.PATCH`

| 版本变更 | 触发条件 | 示例 |
|---------|---------|------|
| MAJOR | 不兼容的 API 变更 | 1.0.0 → 2.0.0 |
| MINOR | 向下兼容的新功能 | 1.0.0 → 1.1.0 |
| PATCH | 向下兼容的 Bug 修复 | 1.0.0 → 1.0.1 |

### 版本号同步

版本号在以下文件中必须一致，发布前由脚本统一更新：

| 文件 | 字段 |
|------|------|
| `src-tauri/Cargo.toml` | `version` |
| `src-tauri/tauri.conf.json` | `version` |
| `package.json` | `version` |
| 安装脚本 | 版本变量 |

### 发布流程

```
1. 确认所有 PR 已合并，main 分支绿色
2. 运行 ./scripts/check.sh 确认全量通过
3. 更新版本号（所有文件同步）
4. 更新 Change Log（双语）
5. 提交版本号变更：chore: bump version to x.y.z
6. 打 Tag：git tag vx.y.z
7. 推送 Tag：git push origin vx.y.z
8. 构建发布制品（NSIS / DMG）
9. 刷新文档（README / Roadmap 双语）
10. 发布 Release（附制品和 Change Log）
```

### 发布前检查清单（DoD）

- [ ] `./scripts/check.sh` 全量通过
- [ ] 版本号四处同步一致
- [ ] Change Log 已更新（双语）
- [ ] Tag 已打并推送
- [ ] 发布制品已构建
- [ ] 文档已刷新（README / Roadmap）
- [ ] 无遗漏在临时分支的代码

### Change Log 格式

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

---

## 文档规范

### 语言

| 内容类型 | 语言 |
|----------|------|
| 项目文档 | 中文（主） |
| 代码注释 | 英文 |
| Commit Message | 英文 |
| PR 描述 | 中文 |
| Change Log | 双语 |

### Diátaxis 框架

| 类型 | 用途 | 目录 |
|------|------|------|
| Tutorials | 手把手教程 | `docs/tutorials/` |
| How-to Guides | 操作指南 | `docs/how-to-guides/` |
| Reference | 技术参考 | `docs/reference/` |
| Explanation | 原理与决策 | `docs/explanation/` |

过程性文档（代码审查报告、缺陷报告）不进 `docs/`，归档到外部知识库。`docs/` 只保留规划、决策、方法论相关的内容。

### 文档刷新要求

特性归档后必须刷新相关文档：

| 文档 | 刷新时机 | 要求 |
|------|---------|------|
| README.md | 功能变更 | 双语 |
| Change Log | 每次发布 | 双语 |
| Roadmap | 里程碑达成 | 双语 |
| AGENTS.md | 架构变更 | 英文 |
| explanation/ | 设计决策变更 | 中文 |

---

## AI Agent 协作规范

> 以下规范针对 AI Agent，人类开发者了解即可。

### 允许

- 创建分支、提交代码、创建 PR
- 生成的代码必须通过 `./scripts/check.sh`
- 门禁全绿且发布证据表齐备时，按 [自主发布治理](../explanation/release-process.md) 的触发判据与发布阶梯 L1–L6 自主发布版本
- 按 [依赖治理](../explanation/dependency-governance.md) 的分级规则（R1–R4）升级依赖，lock 文件与 manifest 同一提交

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
| 在 main 分支直接提交 | 必须走特性分支 + PR |
| 用 `127.0.0.1` 做浏览器测试 | 本机代理可能拦截，使用 `localhost` |
| 丢弃 squash 合并的完整性断言 | 只跑 check.sh 不证明分支内容全进了 main，见"合并策略"第 4 条 |
| 以 `check.sh` 全绿作为修复证明 | check.sh 是最低门槛，不是充分条件；宣称修复必须绑定可复现证据（测试名/截图/命令输出），无证据=未修复 |
| 中断的 agent 换人时不留现场快照 | 先 `git diff > 现场存档` 再交接，防止接手者误还原丢工作 |
| 跳过发布阶梯 | 任一阶梯失败即中止，修复后从 L1 重跑全序列；无发布证据表 = 未发布（见「自主发布治理」） |
| 静默放宽指标 | 发布判据必须可机械核对；无法核对的一律归入禁止发布，禁止口头放宽 |
| lock 与 manifest 分离提交 | Cargo.lock 必须随 Cargo.toml 提交；pnpm-lock.yaml 与 package.json 同理（依赖治理 R1–R4 提交纪律） |
| 未登记的 `#[allow(deprecated)]` | 豁免必须带注释理由并登记，见依赖治理 §4.2 豁免登记 |

---

## 测试规范

### 测试类型

| 类型 | 方法 | 工具 |
|------|------|------|
| 单元测试 | Rust `cargo test` + React 组件测试 | `cargo test` / `pnpm test` |
| 集成测试 API | 基于 API 的端到端测试 | `reqwest` + 断言 |
| 集成测试 UI | 基于浏览器操作页面 | `localhost`（不用 `127.0.0.1`，避免代理拦截） |
| 回归测试 | 新功能 + 已有功能回归 | 每个问题登记 Issue |
| 签名一致性 | Rust 输出与 Python 原版逐字节对比 | 独立测试用例 |
| 视觉验证 | 生成 → 渲染 → 截图 → 分析 → 修正 | 截图 + 视觉分析 |

### fixture 与 golden 约定

测试输入与期望输出统一放在 `src-tauri/tests/fixtures/`，约定细节见
[该目录的 README](../../src-tauri/tests/fixtures/README.md)。要点：

- **用途**：`fixtures/` 存喂给被测代码的输入（URL、请求参数、配置等）；
  `fixtures/golden/` 存"输出对照表"——被测代码的实际输出与之比对，签名
  一致性测试（Phase 1 起）即落在此处。
- **命名**：`snake_case`，按特性加前缀；输入与期望输出靠**同名主干**
  配对——`fixtures/<主干>.<输入扩展名>` 对 `fixtures/golden/<主干>.<输出
  扩展名>`，一文件一用例。
- **引用方式**：测试内优先 `include_str!` / `include_bytes!` 编译期嵌入
  （文件缺失直接构建失败）；过大或过多时才用运行期 `fs::read`（相对
  `CARGO_MANIFEST_DIR` 的 `tests/fixtures/...` 路径）。
- **维护**：golden 文件只能随行为变更同提交显式更新并说明原因；测试
  不得向该目录写入任何内容；夹具中禁止出现真实 Cookie/Token，一律用
  合成占位值。

### 交付流程

每个特性/阶段的完整交付流程：

```
1. 创建特性分支 + worktree
2. 开发（含 pre-review）
3. subagent 交叉审视设计合理性/完整性/边界情况
4. 修复审视发现的问题
5. 2 轮集成测试（API + 浏览器 UI）
6. 回归测试（新功能 + 已有功能回归）
7. 每个问题登记 Issue + 输出测试报告
8. 全部通过后刷新文档（双语）
9. 合入特性分支/公共分支，推送远程
10. 归档（Squash 合并到 main，推送远程）
```

### 测试注意

- 浏览器测试使用 `localhost`，不用 `127.0.0.1`（本机代理可能拦截 IP 请求）
- 测试需控制并发度，避免大量重复进程同时启动导致系统过载
- 每轮缺陷处理后应正确构建和重启服务，再验证

### 组件测试与敌意数据样本（必选）

- **组件测试必选**：新增页面或修改渲染路径的 PR 必须包含组件测试（`*.test.tsx`），覆盖至少一个正常态渲染和**一个敌意数据态**（缺字段 DTO / 失败响应 / 空 profile 不白屏）。自 M7 T7.1 起两种范式并存互补（DR-1 闭环）：
  - **SSR 渲染契约**：`renderToString` 范式（vitest 默认 `node` 环境），断言渲染串里的 `data-*` 钩子与文案——快、无 DOM，守静态渲染面与敌意草稿的回退。
  - **jsdom 真 DOM 交互**：文件头加 `// @vitest-environment jsdom` 注释按文件切换到 jsdom 环境（`jsdom` 与 `@testing-library/react` / `@testing-library/dom` 均为 **devDependency**，经 [依赖治理](../explanation/dependency-governance.md) §6 选型引入（R3 级验证纪律），MIT 许可，零运行时依赖），用 `render` / `fireEvent` 驱动真实事件——滑块拖动、导入/导出点击、保存、敌意导入 alert 渲染、键盘 focus 挂载动作层（PB-4）等交互路径与 hostile 态。jsdom 不提供 `window.matchMedia`，该类测试在 `beforeAll` 自行 polyfill；默认环境仍是 `node`，既有 SSR 套件不受影响。
  - 交互路径另以纯控制器表驱动测试 + 浏览器真 DOM 截图佐证。jsdom 交互测试与 SSR 契约**互补而非替换**：SSR 守渲染串契约，jsdom 守 `renderToString` 触不到的真实事件与文档应用（`<html>` 的 `data-theme` / `.dark` / 内联调色板 / `data-reduced-motion`）。
- **敌意样本纳入必选**：敌意数据样本（缺字段 JSON、serde 枚举漂移 payload、空 profile）须与 fixture 种子态分开管理，命名前缀 `hostile-`，放在 `src-tauri/tests/fixtures/` 下。fixture 种子态（happy path）不计入组件测试覆盖证据。
- **无组件测试 = 未完成**：PR 缺少 `*.test.tsx` 时视为未完成，审查者直接 Request Changes。

---

## 审查方法论

审查方法论详见 [缺陷审查方法论](../explanation/audit-methodology.md)。

核心要点：
- 至少两个独立 subagent 从不同维度审查
- P0-P3 分级
- 视觉验证闭环不可省略
- 2 轮集成测试（API + 浏览器 UI）
