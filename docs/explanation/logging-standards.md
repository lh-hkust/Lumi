# 日志规范

**tracing crate + 四级分层 + 敏感信息脱敏 + 结构化 span，确保生产问题可定位。**

## 日志分级

| 级别 | 使用场景 | 示例 |
|------|---------|------|
| ERROR | 操作失败，需要用户或系统介入 | 下载失败、Cookie 失效、文件写入错误 |
| WARN | 非预期但可恢复的情况，不影响主流程 | 限流退避重试、磁盘文件缺失但数据库有记录 |
| INFO | 关键业务节点，用户可见的状态变更 | 任务开始/完成、账号登录成功、定时任务触发 |
| DEBUG | 开发调试信息，生产环境默认关闭 | API 请求/响应详情、签名参数、并发队列状态 |

## tracing 用法规范

### Span 标注

关键函数使用 `#[instrument]` 标注，携带上下文标识：

```rust
#[instrument(skip(self, cookies), fields(task_id = %task.id, sec_uid = %sec_uid))]
async fn download_user_posts(&self, task: &Task, sec_uid: &str) -> Result<BatchResult> {
    // ...
}
```

### map_err 保留上下文

错误处理链必须携带 task_id/item_id，确保错误日志可关联到具体任务和作品：

```rust
// 正确：错误携带上下文
.map_err(|e| Error::DownloadFailed { task_id: task.id, item_id: aweme_id, source: e })

// 错误：丢失上下文
.map_err(|e| Error::Generic(e.to_string()))
```

### tokio::spawn worker 防护

spawn 的 worker 必须捕获 panic 并记录日志，不能静默丢失：

```rust
tokio::spawn(async move {
    let result = std::panic::catch_unwind(AssertUnwindSafe(|| {
        // worker 逻辑
    }));
    if result.is_err() {
        tracing::error!(task_id = %task_id, "worker panic, task silently lost");
    }
});
```

## 日志文件策略

| 配置项 | 默认值 | 说明 |
|--------|--------|------|
| 日志目录 | `logs/` | 程序数据目录下 |
| 文件滚动 | 按日期 | 每天一个文件 `app-2026-12-02.log` |
| 自动清理 | 30 天 | 用户可在设置中配置 |
| crash 日志 | 独立文件 + 大小上限 | `crash.log` 有 10MB 上限和自动轮转 |
| 输出目标 | 文件 + console | 开发模式同时输出 console |

## 敏感信息脱敏

以下字段在日志中必须脱敏（显示为 `[REDACTED]`）：

| 字段 | 脱敏方式 |
|------|---------|
| Cookie 全部字段 | `[REDACTED]` |
| msToken | `[REDACTED]` |
| UIFID | `[REDACTED]` |
| sessionid | `[REDACTED]` |
| API Key | `[REDACTED]` |
| URL 中的 token 参数 | 查询参数值替换为 `[REDACTED]` |

实现方式：统一通过 `redact` 过滤函数处理，所有日志输出走过滤层。

## UI 层日志

| 规则 | 说明 |
|------|------|
| Error Boundary | React Error Boundary 捕获组件渲染错误，不白屏 |
| 错误上报 | 统一错误上报通道，不裸 `console.error` |
| 用户可见日志 | 只展示 INFO 级以上的人类可读消息 |
| 开发调试 | 开发模式下展示 DEBUG 级日志 |
