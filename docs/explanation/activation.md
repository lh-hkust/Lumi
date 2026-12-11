# 激活码设计

**激活码是签发方签名的离线凭证：绑定一台设备，带适用范围和有效期；验证完全离线，不激活即标准版。**

## 背景

T 4.6（FR-SH-09）为批量收藏与定时收藏引入激活码。需求决策：验证完全离线；不激活仍可收藏单个链接（标准版）；激活码带适用范围（预构建版 / 内测版 / 正式版）和有效期（永久或指定期限）；私钥不入仓库。规格的权威落点是 `product/feature-spec/shell.md` 的 FR-SH-09（规则 ACT-01 到 ACT-06、验收场景 A1 到 A15 与 H1 到 H3），本文解释实现。

## 线格式

```text
LUMI1.<base64url-nopad(body ‖ signature)>
body      = version(1) ‖ fingerprint(16) ‖ expires_at(4, big-endian) ‖ scope(1)
scope     = 0x00 preview / 0x01 beta / 0x02 stable，其他值判为无效码
signature = Ed25519("lumicatch/activation/v1" ‖ body)
```

正文 22 字节，线长 86 字节，整个码 121 个字符。范围字节放进签名正文：它与设备指纹、有效期一样是需要签发方担保的内容，改动任何一个字节都会使签名失效。解析时范围字节不是 0、1、2 之一，判为 `activation_invalid_code`。

## 校验顺序与适用范围

校验顺序固定为**格式 → 签名 → 设备 → 适用范围 → 有效期**，只报告最靠前的原因（ACT-01）。签名一步依次用正式公钥（如果内置）和开发公钥尝试，并记下是哪一把验过的；两把都验不过才是 `activation_bad_signature`。

适用范围按 `preview < beta < stable` 排序，**构建接受不低于自身范围的码**（ACT-02）：

| 激活码（范围 / 签发私钥） | 预构建版构建 | 内测版构建 | 正式版构建 |
|--------------------------|:---:|:---:|:---:|
| preview / 开发私钥 | 接受 | 拒绝：范围低于构建 | 拒绝：开发私钥签发 |
| beta / 开发私钥 | 接受 | 接受 | 拒绝：开发私钥签发 |
| stable / 正式私钥 | 接受 | 接受 | 接受 |

范围一步的两种拒绝各有稳定错误码：`activation_scope_mismatch`（正式公钥验过、但范围低于构建）、`activation_dev_signed`（开发公钥验过的码用在正式版上——这类用户多半是把内测码输进了正式版，文案明确告知去领正式码）。

## 有效期

- 未指定期限时：预构建、内测范围的码默认 30 天；**正式范围的码必须显式指定期限或永久有效，否则签发工具拒绝签发**（ACT-03）。理由：离线签出的码无法吊销，一枚漏写参数的永久正式码收不回来。
- 到达有效期即回到标准版（ACT-04）：已有数据不受影响；单个链接收藏可用；列举型与定时入口被拒；调度器停止。过期判定不缓存，每次读取都重新计算。

## 信任锚的构建期选择

信任锚按构建范围选择，不做成运行时设置——范围是二进制的属性，用户可改的公钥不构成信任锚：

| 构建 | 内置的验签公钥 |
|------|----------------|
| 调试构建、`preview`、`beta` | 开发公钥（始终）；正式公钥（构建时配置了才内置） |
| `stable` | 正式公钥（必须，缺失时 `build.rs` 编译失败）；开发公钥（只用于识别开发私钥签发的码并给出明确拒绝） |

构建范围来自构建期环境变量 `LUMICATCH_RELEASE_CHANNEL`（`preview` / `beta` / `stable`，缺省 `preview`）。**调试构建（cargo 的 debug profile，包括 `cargo test` 与 `tauri dev`）一律属于预构建范围，忽略该变量**——测试结果不取决于开发机是否为出包设置过变量。`build.rs` 用 cargo 提供的 `PROFILE` 变量区分，发布构建的范围不是三个取值之一时编译失败。

## 设备标识

三个平台各有一条来源，哈希方式相同（带固定域前缀的 SHA-256，取前 16 字节；用户看到的设备码是四组八位十六进制数字）：

| 平台 | 来源 | 验证状态 |
|------|------|----------|
| Windows | 注册表 `HKLM\SOFTWARE\Microsoft\Cryptography` 下的 `MachineGuid`（直接 FFI，不引 crate） | 已在实机验证 |
| macOS | IOKit 的 `IOPlatformUUID`（直接声明系统接口，不引 crate） | **尚未在实机验证** |
| Linux | `/etc/machine-id`，不存在时读 `/var/lib/dbus/machine-id`；内容为空或全为零视为读取失败 | **尚未在实机验证** |

读取失败时（ACT-06）：激活状态为"读不到设备标识"，批量收藏与定时收藏不可用、调度器不启动，单个链接收藏不受影响；门控使用专门的稳定错误码 `activation_gate_fingerprint_unavailable`，文案只说明哪些功能不可用，**不引导用户去激活**——这一状态下设置页里没有可走的激活路径。macOS 与 Linux 的实机验证是 T 4.10 发布审查的硬门槛（FR-SH-09-H3），不通过不得发布。

## 门控矩阵

判定原则：**看一次操作创建的采集工作的目标，不看触发入口**。单作品目标是标准版；列举型目标（作者的作品 / 点赞 / 收藏夹、我的点赞 / 我的收藏夹、关注展开）与一切定时触发需要激活；不创建采集工作的操作不设门控；重试沿用所属任务的归类。

| 入口 | 标准版（未激活） |
|------|:---:|
| 单个作品链接收藏（含预览与单作品任务的重试） | ✓ |
| 按作者批量收藏、我的点赞 / 收藏夹、关注展开 | 需激活 |
| 定时任务的新建、启用与执行 | 需激活 |
| 浏览、检索、整理、导入清单、对账、账号、设置、停用与修改定时任务 | ✓ |

门控坐在 IPC 命令层（`ui/activation.rs` 的 `require_capability`），拒绝按状态返回不同的稳定码：`activation_required`（从未激活等）、`activation_gate_expired`（已过期）、`activation_gate_fingerprint_unavailable`（读不到设备标识）。

## 调度器的生命周期

激活不成立时调度器根本不存在（ACT-04）——这是 Shell 层（`app/scheduler_lifecycle.rs`）的组合决定，`core/` 不改：

- **启动**：已激活才构造并启动调度器（并宣布启动完成）；其余状态不启动调度器，也不启动闲时采样器。任务数据（启用状态、下次运行投影）原样保留。
- **运行中激活成功**：启动调度器（幂等——已激活再输一枚新码不会出现第二个调度器）；已启用的固定间隔任务里错过的那些各补跑一次。
- **运行中到期**：Shell 每 30 分钟按系统时钟复查一次（固定间隔复查而非一次性长睡眠，对时钟调整稳健）；发现不再是已激活时，停止调度器并**清空它发布的熔断冷却时间**（否则回到标准版的用户单链接收藏一旦触发熔断要等一个调度周期才恢复，而不是默认的 10 分钟）。已开始的作业跑完；不再产生新的定时作业；界面收到 `activation_changed` 事件。

## 密钥

- **开发公钥**是代码常量（`app/activation/code.rs` 的 `ACTIVATION_DEV_PUBLIC_KEY`），随代码提交。
- **开发私钥**是一个 32 字节 Ed25519 种子，以 64 个十六进制字符写在 `src-tauri/.secrets/activation-dev.seed`（整个目录被 `.gitignore` 忽略）。第一次生成：

  ```bash
  cargo run --offline --example issue_activation -- --generate-dev-key
  # 把打印出的公钥数组粘贴进 code.rs 的 ACTIVATION_DEV_PUBLIC_KEY
  cargo run --offline --example issue_activation -- \
    --device 5a5a5a5a-5a5a-5a5a-5a5a5a5a-5a5a5a5a --scope stable --forever
  # 重新签发测试样本 tests/fixtures/activation_dev_issued_code.txt
  cargo test --test activation
  ```

  种子经仓库之外的渠道发给需要签发激活码的开发者。刚克隆仓库的开发者没有私钥也能编译和运行全部测试——测试在进程内用测试专属种子生成自己的密钥对；九格矩阵用例显式传入信任锚和构建范围。
- **正式密钥对**：生成与保管是 T 4.10 的发布门禁项——正式密钥对已生成并配置；正式构建在不含 `src-tauri/.secrets/` 的干净检出上进行；`git ls-files` 中不存在任何 `.seed` 文件。
- 签发工具（`examples/issue_activation.rs`）按顺序取私钥：`--key <路径>`、环境变量 `LUMICATCH_ACTIVATION_ISSUER_KEY`、默认路径 `src-tauri/.secrets/activation-dev.seed`；都找不到时以退出码 1 结束并打印生成步骤。激活码只打印到标准输出；标准错误输出摘要（设备、范围、有效期）。

## 隔离

激活模块是 Shell 上下文的一部分，独立于业务上下文。源码级隔离测试（`tests/activation_isolation.rs`）在两个方向上钉住边界：模块不引用 `core`、`storage`、`account`、`platform`、网络接口；业务上下文不引用激活。按位置的白名单断言保证 32 字节数组字面量只出现在开发公钥一处、签发工具不带任何密钥材料、`.gitignore` 含 `src-tauri/.secrets/` 且 git 索引中无 `.seed` 文件。
