# 签名引擎设计

**签名算法用 Rust 原生重写，盐值从配置文件加载，换盐改配置无需重新编译。**

## 背景

抖音自 2026-08 起逐步用 `ArgusSecurityPlugin` 门禁覆盖所有核心接口，要求请求携带 `x-secsdk-web-signature` + `UIFID` cookie。jiji262/douyin-downloader (MIT) 实现了四套签名算法，本项目参考其 Python 实现用 Rust 原生重写。

## 四套签名算法

| 算法 | 用途 | Rust 模块 | 复杂度 |
|------|------|----------|--------|
| websign | Argus 门禁签名 | `sign/websign.rs` | ⭐ 极低 |
| XBogus | 网页 API 请求签名 | `sign/xbogus.rs` | ⭐⭐ 低 |
| XGorgon | App 接口签名（0404版） | `sign/xgorgon.rs` | ⭐⭐ 低 |
| ABogus | 替代签名 | `sign/abogus.rs` | ⭐⭐⭐ 中 |

### websign 签名公式

```
签名 = md5({uifid}_{timestamp}_{盐}_{签名前的完整查询串})
```

- 盐取自页面 secsdk-strategy 字符串表，抖音会定期换盐
- `uifid` 来自 cookie 中的 `UIFID_TEMP` 或 `UIFID`

## 盐值外部化设计

签名盐值和平台参数从 `sign_config.toml` 加载，不硬编码在代码中：

```toml
# sign_config.toml
[douyin]
secsdk_salt = "A96D855A08C0A9707F8BEF0D9A527E4E"
app_id = 1128
app_version = "39.5.0"
device_model = "Pixel 6"
```

| 维度 | 硬编码 | 外部化（选定） |
|------|--------|-------------|
| 换盐操作 | 改代码 + 重新编译 | 改配置文件即可 |
| 维护频率 | 每次换盐需发版 | 改配置，不发版 |
| 用户自行更新 | 不可能 | 可手动更新配置文件 |
| 远程更新预留 | 难 | 可从远程端点拉取配置 |

### 换盐场景的工作流

```
抖音换盐 → 签名失效（403）→
  检查上游是否已更新 →
  提取新盐值 → 更新 sign_config.toml →
  验证签名一致性 → 恢复正常
```

无需重新编译 Rust 代码，无需发布新版本。

## Python → Rust 模块对应

| Python 模块 | Rust 模块 | 依赖变化 |
|-------------|-----------|---------|
| `aiohttp` | `reqwest` (async) | HTTP 客户端 |
| `hashlib.md5` | `md5` crate | MD5 哈希 |
| `base64` | `base64` crate | Base64 编解码 |
| `json` | `serde_json` | JSON 序列化 |
| `random` / `string` | `rand` crate | 随机数生成 |
| `time` | `std::time` | 时间 |
| `Playwright` | Tauri WebView | 浏览器自动化 |

## 验证策略

签名引擎必须有逐字节一致性测试——Rust 输出与 Python 原版对比：

```rust
#[test]
fn test_websign_parity() {
    let result = websign(uifid, timestamp, salt, query);
    assert_eq!(result, "expected_md5_hex_from_python");
}
```

## 风控应对策略

| 场景 | 策略 |
|------|------|
| 403/429（限流） | 退避重试（1s, 2s, 5s） |
| Argus 拒绝（Uifid Not Found） | 提示重新登录 |
| 滴水节点（PCDN 慢节点） | 吞吐地板 20KB/s，放弃换候选 |
| 付费内容（charge_info.is_charge_content） | 检测并拒绝下载 |
| 日常作品（story_25_filter） | App 接口兜底（XGorgon 签名） |
