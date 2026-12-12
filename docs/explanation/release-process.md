# 版本管理与发布流程

**语义化版本 + 四处同步 + 发布前 DoD 清单 + 制品命名规范。**

## 语义化版本

遵循 [SemVer](https://semver.org/) 规范：`MAJOR.MINOR.PATCH`

| 版本变更 | 触发条件 | 示例 |
|---------|---------|------|
| MAJOR | 不兼容的 API 变更 | 1.0.0 → 2.0.0 |
| MINOR | 向下兼容的新功能 | 1.0.0 → 1.1.0 |
| PATCH | 向下兼容的 Bug 修复 | 1.0.0 → 1.0.1 |

## 版本号同步

版本号在以下文件中必须一致，发布前统一更新：

| 文件 | 字段 |
|------|------|
| `src-tauri/Cargo.toml` | `version` |
| `src-tauri/tauri.conf.json` | `version` |
| `package.json` | `version` |
| 安装脚本 | 版本变量 |

## Tag 命名

```
v{MAJOR}.{MINOR}.{PATCH}
```

示例：`v0.1.0`、`v1.0.0`、`v1.2.3`

## 发布前检查清单（DoD）

- [ ] `./scripts/check.sh` 全量通过
- [ ] 版本号四处同步一致
- [ ] Change Log 已更新（双语）
- [ ] Tag 已打并推送
- [ ] 发布制品已构建且命名规范
- [ ] 文档已刷新（README / Roadmap / Change Log 双语）
- [ ] 无遗漏在临时分支的代码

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
9. 刷新文档（README / Roadmap 双语）
10. 发布 Release（附制品和 Change Log）
```

## 制品命名规范

制品名称必须包含 OS 和架构标识：

| 平台 | 命名格式 | 示例 |
|------|---------|------|
| Windows x64 安装包 | `LumiCatch_{version}_x64-setup.exe` | `LumiCatch_0.1.0_x64-setup.exe` |
| Windows x64 便携版 | `LumiCatch_{version}_x64-portable.zip` | `LumiCatch_0.1.0_x64-portable.zip` |
| macOS Apple Silicon | `LumiCatch_{version}_aarch64.dmg` | `LumiCatch_0.1.0_aarch64.dmg` |
| macOS Intel | `LumiCatch_{version}_x64.dmg` | `LumiCatch_0.1.0_x64.dmg` |

Tauri bundler 的默认产物文件名即本表命名（`{productName}_{version}_{arch}-setup.exe` / `.dmg`）；`scripts/build.sh` 与 `build.ps1` 在打包后按本表现行版本号逐一核名（多出的旧版本产物会使门禁失败），并同门禁 NFR-RES-01 体积（<15MB）与产物秘密扫描（无 `.secrets` / `*.seed`）。

便携版 zip（`{version}_x64-portable.zip`）不由 bundler 产出（Tauri 2.11.5 Windows bundler 仅支持 msi/nsis）：`build.sh` / `build.ps1` 在安装包构建后从同一 release 构建组装——`lumicatch.exe`、`WebView2Loader.dll`（与 resources map 相同的 webview2-com-sys OUT_DIR 来源，落在 exe 旁即加载器查找位置）、`sign_config.toml`、`portable.marker`（便携标记，见下节）。产出落 `bundle/portable/`，与安装包同受命名/体积（NFR-RES-01 <15MB）/秘密扫描三道门禁。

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
