# 抖音 API Rust 移植与「平台限流」根因分析

> 文档地图定位：原理象限（explanation）——「理解抖音 API Rust 移植与限流根因」。上游姊妹篇是[签名引擎设计](sign-engine-design.md)（算法层），本文是**端点/参数层**的对齐与移植设计基线（T2–T4）。

**结论先行：登录后"收藏/点赞/关注三个清单全部报平台限流"不是 QPS 限流，也不是签名算法未适配——是三条链共享的首步端点与两条链自身的端点/参数/分页形状偏离参考实现（结构性断链），而表现层把 SignFailure 家族的确定性失败渲染成了"平台限流"。**

本文全部为白盒分析（只读源码对照，未真机运行、未对抖音发起任何真实请求）。对照口径：jiji262/douyin-downloader（MIT，Python）本地副本，以下称"参考实现"。

---

## 1. 缺陷现象与复现路径

用户报告：登录抖音账号后，查询已登录账号的**收藏列表、点赞列表、关注列表**，全部报"平台限流"。

白盒复现路径（UI → IPC → adapter → 端点 → 错误归类 → 表现码 → 文案）：

1. **UI → 任务**：账号清单入口创建 `my_likes` / `my_collections` / `following_selection` 目标（`src-tauri/src/platform/douyin/mod.rs` L154-156 声明三类支持）。
2. **IPC → 采集引擎**：引擎按页 walk（`list_page`）拉取，每页经 `fetch_page`（`src-tauri/src/core/acquisition/listing.rs` L776-886）的重试-退避环；adapter 入口为 `DouyinAdapter::list_page` / `list_following`（`mod.rs` L196-220）。
3. **adapter → 共享首步**：三条链的**第一页**都先解析登录账号自己的 sec_uid——`list.rs` 的 `ListingRoute::My` 分支（L185-214）与 `following.rs`（L106-114）都调用 `resolve_own_sec_uid`（`list.rs` L368-407），它向 **`GET /aweme/v1/web/im/user/info/`** 发一个不带签名的请求（仅 `WEB_HEADERS` + Cookie 头，L372-380）。
4. **端点应答 → 错误归类**：该 IM 路由的应答若不带 `data.user.sec_uid` / `data.sec_uid` 字段（L398-405），或应答非 200/非 JSON，则报 `SignFailure`（"the own-identity answer carried no sec_uid (endpoint drift?)"，L403-405）。
5. **SignFailure → 限流表现**：`SignFailure` 属 ERR-01 可重试桶（`contract.rs` L1072-1083）→ `fetch_page` 进入重试-退避环（`PAGE_RETRY_BUDGET = 3`，`listing.rs` L137）：首试失败记第 1 次退避，首试 + 前两次重试共 **3 次连续退避**后 **TSK-12 熔断开闸**（`throttle.rs` L393 `BREAKER_THRESHOLD = 3`，L391-392 为其 doc 注释）→ 预算内的第 4 次尝试在循环顶部被熔断检查拒绝（`listing.rs` L786-794）→ `PageFetchError::Blocked("rate_limited")`。
6. **表现码 → 文案**：run 以 `rate_limited` 表现码阻塞，渲染 `errors.rate_limited` 文案（`src/locales/zh-CN.json` L826）："疑似平台风控：该接口需网页端签名，当前版本直连受限。稍后重试或换个时段再试"；退避期间任务中心渲染 J2-E 横幅 `tasks.action.backing_off`（L880）："平台限流，自动退避中…预计 {{time}}"。

关键机制细节（错误归类链的最后一环）：**熔断在第 3 次 adapter 调用失败后立即开闸，页重试预算（3 次）还没耗尽**——第 4 次尝试在 `fetch_page` 循环顶部就被熔断检查拒绝（`listing.rs` L788-794），run 直接以 `Blocked("rate_limited")` 终止，底层真实的 `sign_failure` 表现码**根本轮不到出现**。三条链共享同一首步、同一平台键、同一熔断器，因此在同一时间窗内先后全部以"平台限流"失败——与用户报告的症状完全吻合。

---

## 2. 根因判定表

每条断链一行：LumiCatch 现状（文件:行号 + 代码原文摘录）vs 参考实现（文件:行号 + 原文摘录）vs 判定。

### 断链一（共享首步，三链全灭的最可能根因）：自有身份解析端点

| 侧 | 证据 |
|---|---|
| LumiCatch | `list.rs` L104：`const USER_INFO_ENDPOINT: &str = "https://www.douyin.com/aweme/v1/web/im/user/info/";`——模块文档自述 ASSUMPTION（L24-33："the probe lane's own endpoint… unsigned"）。`resolve_own_sec_uid`（L368-407）要求应答携带 `body["data"]["user"]["sec_uid"]` 或 `body["data"]["sec_uid"]`（L398-405），否则 `SignFailure`（"endpoint drift?"）。 |
| 参考 | `core/api_client.py` L1424-1440 `get_self_info`：`GET /aweme/v1/web/user/profile/self/`，带 `_default_query` 全参数表经 a_bogus/X-Bogus 签名直连（`_request_json`，非裸请求），"no `sec_uid` parameter needed. Returns the `user` dict (containing `sec_uid`, `uid`, `nickname`…)"。**参考仓库全文无一处 `im/user/info`**（grep 零命中）。 |
| 判定 | **端点形状断链**。`im/user/info` 是 LumiCatch 自选的 ASSUMPTION 端点，参考实现从未使用；参考的自有身份解析是 `profile/self`（返回 `user.sec_uid`）。 |

**核心佐证——登录探针同端点但容错口径不同**（这正是"能登录、但三个清单全限流"这组症状的解释）：

- 登录探针 `account/probe.rs` 用**同一个** `/aweme/v1/web/im/user/info/`（L43 `PROBE_ENDPOINT`），但它的分类只要求"200 且 JSON 且非登录态"即判 `Valid`（L162-177：`is_login_required(&body)` 为假 → `ProbeOutcome::Valid`），**完全不读 body 里任何字段**；模块文档 L17-19 自述 ASSUMPTION："the reference client has no dedicated session-probe endpoint… so this route is our choice"。
- 昵称解析器 `account/profile.rs` 也用同一端点（L77 `PROFILE_ENDPOINT`），读 `data.user.nickname`（L38-41，同样 ASSUMPTION），但失败仅降级为默认标签、**不报错**（"A nickname that fails to resolve is never a login failure"，L42-44）。
- 因此：IM 路由只要回一个 200 JSON 且不含登录标记——哪怕应答形状里根本没有 `sec_uid` 字段——探针即判"登录成功"；而 `resolve_own_sec_uid` 要求 `data.user.sec_uid` 字段存在。三个消费方对同一端点三种口径，"登录成功 + 三个清单首步必败"恰好同时成立。

### 断链二（my_collections）：收藏作品列表端点与请求形状

| 侧 | 证据 |
|---|---|
| LumiCatch | `list.rs` L93：`const COLLECT_ENDPOINT: &str = "https://www.douyin.com/aweme/v1/web/aweme/collect/";`（模块文档 L18/L22 自述 ASSUMPTION："no reference-backed public endpoint…the collect family is the closest documented shape"）。按 GET + `sec_user_id` + `max_cursor` + `count` 分页（L205-213）。且该路径**不在** 14 路径桥白名单内（`bridge/mod.rs` L93-108 无此路径；测试 L302 将其列为拒绝匹配案例，D4 行）——永远走直连。 |
| 参考 | `core/api_client.py` L1337-1369 `get_user_collection`：**POST** `/aweme/v1/web/aweme/listcollection/`（门禁端点，`_request_json_gated`），**form-encoded body 携带 `{"count": count, "cursor": max_cursor}`**（L1363），query 带 `publish_video_strategy_type=2`、`version_code=170400`、`version_name=17.4.0`（L1351-1357），请求头 `Content-Type: application/x-www-form-urlencoded`、`Referer: https://www.douyin.com/user/self?showTab=favorite_collection`（L1364-1367）。 |
| 判定 | **端点、方法、参数位置三者整体错误**：GET `collect/` vs POST `listcollection/`；游标在 query vs 在 form body；LumiCatch 现用的 `collect/` 路径连参考的门禁白名单都不在（永远直连，无页面桥机会）。 |

### 断链三（following）：关注列表参数/分页/响应键

| 侧 | 证据 |
|---|---|
| LumiCatch | `following.rs` L67 端点 `/aweme/v1/web/user/following/list/`（与参考一致）；L122-127 参数仅 `sec_user_id` + `offset` + `count=20` + **`source_type=4`**（L75）；分页是 **offset 递增**（L202：`offset + PAGE_SIZE`）；响应只读 **`following_list`**（L235）。全模块事实均为 ASSUMPTION（L12："every endpoint fact below is an ASSUMPTION"）。 |
| 参考 | `core/api_client.py` L1282-1323 `get_following_page`：参数是 **`user_id` + `sec_user_id` 双字段 + `offset=0` + `count` + `source_type=1` + `gps_access=0` + `address_book_access=0` + `min_change=0`**（L1301-1312），分页是**时间游标**——响应的 `min_time` 作为下一页的 `max_time` 传回（L1313-1314 传入、L1321 读出）；响应键归一化三选一 **`followings` / `follow_list` / `user_list`**（L1318）；docstring L1292-1295："Douyin's web endpoint paginates via time-based cursoring…the `count` parameter is capped at 20 by the server"。 |
| 判定 | **参数形状与分页机制整体错误**：缺 `user_id`、`source_type` 值错（4 vs 1）、缺三个访问标记参数；offset 分页 vs 时间游标分页（错分页方式会导致第二页起要么重复要么空）；响应键单一 vs 三键归一化。 |

### 参数表面差异（清单链的次级差异，非首灭根因）

`list.rs` 的 `web_param_table`（L517-546）与参考 `_default_query`（`api_client.py` L477-510）逐项对照：

| 差异 | LumiCatch 清单参数表 | 参考实现 | 影响 |
|---|---|---|---|
| `support_h265` / `support_dash` | 缺（`list.rs` L517-546 无） | 有，`"1"`/`"1"`（L506-507） | 门禁端点（favorite/post）的参数形状不完整 |
| `uifid` 参数 | 缺（仅 detail 链的 `detail_send_spec` 带，`meta.rs` L818） | `_default_query` 带空串占位（L508）；**门禁请求**在 `_request_json` 里以真实 uifid 覆盖（L570-572 `if websign_uifid: params = {**params, "uifid": websign_uifid}`） | 门禁端点直连形状偏移 |
| `msToken` 参数 | 缺（同上仅 detail 链带，`meta.rs` L819） | 带真实或 fallback token（L478/L509） | 同上 |
| `locate_query=false` | 缺 | 用户作品/点赞翻页带（`_build_user_page_params` L1000） | 作品/点赞页形状偏移 |
| post 列表附加参数 | 缺 | `show_live_replay_strategy=1`、`need_time_list=1`、`time_list_query=0`、`whale_cut_token=""`、`cut_version=1`、`publish_video_strategy_type=2`（`get_user_post` L1092-1101） | 作品页形状偏移 |
| collects 家族版本覆盖 | 缺 | `version_code=170400` / `version_name=17.4.0`（`_build_collect_page_params` L1331-1332；`get_user_collection` L1355-1356） | 收藏家族专用覆盖缺失 |

注：detail 链（`meta.rs` L788-826 `detail_send_spec`）的参数表**已含** `support_h265`/`support_dash`/`uifid`/`msToken`——参数表差异只在清单链，说明这不是算法层问题，是清单链建表时未对齐参考的 `_default_query`。

### 签名引擎本身：已移植且未被证伪

`src-tauri/src/platform/douyin/sign/` 下 websign/xbogus/abogus/xgorgon/ms_token 五模块齐全（`sign/mod.rs` L20-22："Byte-exact parity with the Python original is pinned by golden fixtures in `tests/fixtures/golden/sign/`，consumed by `tests/sign_golden.rs`"；fixtures：abogus.json / websign.json / xbogus.json / xgorgon.json / ms_token.json）。`sign_web_query`（`meta.rs` L832-876）的 a_bogus→X-Bogus→websign 门禁链与参考 `build_signed_path`（`api_client.py` L516-529）+ `sign_web_url`（`utils/websign.py` L41-61）一致；桥白名单 14 路径与参考门禁端点集一致。**根因不在"未适配签名算法"**。参考实现的 websign 直连要求（签名接查询串最后、uifid 放请求头、`URL(..., encoded=True)` 原样发送，`websign.py` L4-10/L48-51）在 LumiCatch 直连链已等价实现（`meta.rs` L710-714 Cookie+uifid 头；`meta.rs` L868-875 签名拼接在最后）。

### 顺带记录（分析附录，非本缺陷根因）

- `my_likes` 端点与参考 `get_user_like` **一致**（`/aweme/v1/web/aweme/favorite/` + sec_uid 键入，参考 L1128-1133；LumiCatch L89）——断链一修复后该链路形状对齐，应可用。
- 参考实现记录了"游客态翻页 17 字节空壳"坑（`api_client.py` L1105-1126 `_normalize_post_page` 的 `pagination_missing`：游客身份第一页之后的任何游标只回 `{"status_code":0}`）。自有清单是登录态，不受此影响；但未来若支持游客态清单拉取，须移植 `pagination_missing` 判定，见风险表。
- 真实 msToken 生成（mssdk POST + F2 conf）LumiCatch 未实现——当前 `sign/ms_token.rs` 只有随机 fallback（L54-55 `gen_false_ms_token`，182 字符 + `==`）。这不是本缺陷根因（首步失败发生在 msToken 无关的 `im/user/info` 无签名请求上），但是移植设计的必选项（见 §4）。

### 根因总判定

| 候选根因 | 判定 | 依据 |
|---|---|---|
| QPS/请求量限流 | **排除** | 三个自有清单每次必然失败（首步确定性失败，见断链一/断链二/断链三）；失败不随请求量增长出现，而是每轮 walk 的第一个请求即失败；403/429 真实限流路径（`meta.rs` L414-419 等处的 `429→RateLimited`）存在但本缺陷不命中。 |
| 签名算法未适配 | **排除** | §2 签名引擎小节：五算法已移植 + golden 测试；首步请求根本**不带签名**（裸 GET）。 |
| **结构性端点/参数断链** | **确认（根因）** | 断链一（共享首步）+ 断链二（收藏端点）+ 断链三（关注参数/分页）；探针同端点容错口径差异解释"登录成功"与"清单全灭"并存。 |
| 表现层放大 | **确认（体验根因）** | SignFailure 家族（403/非 JSON/`status_code!=0`/空 body/字段缺失）被 ERR-01 归入可重试 → 3 次退避 → TSK-12 熔断 → `rate_limited` 表现码 + J2-E 横幅 + 与 `sign_failure` 字节相同的文案——用户无从区分。 |

---

## 3. 错误归类链剖析

把一个确定性 SignFailure 放大成"平台限流"体验的完整链路：

```
adapter 首步 SignFailure（确定性：端点形状断链）
  │ contract.rs L1072-1083：is_retryable → true（ERR-01：Network/RateLimited/SignFailure 同桶）
  ▼
listing.rs fetch_page L776-886：PAGE_RETRY_BUDGET=3（L137）
  ├─ 每次可重试失败：throttle.record_failure → TSK-11 阶梯等待 1s→2s→5s（throttle.rs L375-380）
  │   同时 hub.update 发布 BackingOff 快照 → J2-E 横幅"平台限流，自动退避中…预计 mm:ss"
  ├─ 第 3 次连续退避：BREAKER_THRESHOLD=3（throttle.rs L393）→ TSK-12 熔断开闸
  └─ 第 4 次尝试在循环顶部被熔断拒绝（L788-794）→ PageFetchError::Blocked("rate_limited")
  ▼
run 以表现码 rate_limited 阻塞（真实错误码 sign_failure 从未成为 run 的终态表现码）
  ▼
zh-CN errors.rate_limited（L826）≡ errors.sign_failure（逐字节相同）：
"疑似平台风控：该接口需网页端签名，当前版本直连受限。稍后重试或换个时段再试"
（en-US 两键同样逐字节相同）
```

三个设计事实叠加成"必然表现为限流"：

1. **ERR-01 把 SignFailure 与 RateLimited 归入同一可重试桶**（`contract.rs` L913、L1072-1083）。这个分组本身对"签名参数暂时性失效"（如 msToken 过期）是合理的；但它无法区分"暂时性签名失败"与"结构性端点断链"（后者重试永远无效）。
2. **熔断阈值（3）≤ 页重试预算（3）**，且熔断拒绝先于重试耗尽发生——run 终态表现码由熔断路径（`rate_limited`）决定，而非底层错误码（`sign_failure`）。
3. **`errors.rate_limited` 与 `errors.sign_failure` 文案逐字节相同**（两语言皆然），用户即使看到 `sign_failure` 也无法与限流区分。

**整改建议（本阶段不改，列为后续项）**：断链修复、语义重新校准后，`rate_limited` 文案应只保留给真实 429/退避场景；`sign_failure` 文案应指向"接口适配问题，请升级版本"类语义；ERR-01 的 SignFailure 桶可考虑增加"连续 N 次同因失败 → 终态化（不再无限退避）"的判定，避免结构性失败反复占用熔断器。此为分析结论的后续项，不在本次修复范围。

---

## 4. Rust 移植设计（T2–T4 设计基线）

把参考实现的 `DouyinAPIClient`（及其 auth/utils 依赖）移植为一个**纯 Rust library crate**，应用层（tauri app crate）只保留适配与桥接。目标分三步：T2 crate 骨架 + 签名迁移；T3 端点方法全量移植；T4 应用侧切换调用点。

### 4.1 crate 与 workspace 结构

```
src-tauri/
├── Cargo.toml            # 增加 [workspace]，members = ["crates/douyin-api"]
├── crates/
│   └── douyin-api/       # 新 library crate（零平台耦合、零 tauri 依赖）
│       ├── Cargo.toml
│       └── src/
│           ├── lib.rs
│           ├── client.rs       # DouyinApiClient：全部 24 端点方法
│           ├── error.rs        # LoginRequired / FailedPayload / RiskControl… 语义化错误
│           ├── ms_token.rs     # MsTokenManager（真实 msToken + fallback）
│           ├── mobile.rs       # App 设备注册 + story 详情 X-Gorgon 链
│           └── sign/
│               ├── mod.rs
│               ├── abogus.rs        # 纯算法（盐值参数注入）
│               ├── xbogus.rs
│               ├── xgorgon.rs
│               ├── websign.rs
│               ├── fingerprint.rs  # BrowserFingerprintGenerator 移植
│               └── ms_token_conf.rs # F2 conf 六字段 + bundled 快照 + 目的性小解析器
```

**workspace 语义不变**：根 `src-tauri/Cargo.toml` 本身是 package（lumicatch app crate），加 `[workspace]` 后根 package 自动是成员（cargo 既定行为），`members = ["crates/douyin-api"]` 补上新 crate。`cargo fmt/clippy/test/build` 在 workspace 根的命令语义不变（自动聚合全部成员），`scripts/check.sh` 的 9 步链不需要改路径；tauri CLI（`tauri build`/`tauri dev`）以 `src-tauri/tauri.conf.json` 定位 app crate，对 workspace 成员形态的 app crate 支持是既定模式。**验证手段**（T2 验收证据）：`cargo build`、`cargo test -p lumicatch -p douyin-api`、`cargo clippy --all-targets -- -D warnings` 于 workspace 根全绿；`pnpm tauri build`（或 `scripts/build.sh`）产出桌面工件且 size 变化在预期内；既有 golden 测试 `tests/sign_golden.rs` 迁移至 crate 后仍字节对齐。

**签名算法迁移纪律（T2 加法式并存 → T4 收敛）**：`sign/` 下五个算法文件在 T2 从应用侧 `src-tauri/src/platform/douyin/sign/` **原样迁移**进 crate（纯算法、盐值参数化注入不变；golden fixtures 一并迁移）——**T2 是加法**：crate 与应用侧 `sign/` 模块双引擎并存，应用侧不引用 crate、行为零变化；应用侧算法文件的删除与调用点重指向发生在 **T4**（收敛方案见 §4.5 第 5 条，中间态风险见 §4.6）。唯 `sign/config.rs`（`sign_config.toml` 加载器）**自始保留在应用侧**——盐值供给是应用配置职责，crate 只接受注入的盐值结构体。golden 测试迁移后在 crate 内跑通即证明"迁移零行为漂移"。

### 4.2 crate 模块语义

- **`sign/`（纯算法层）**：abogus（ABogus + GET `[0,1,8]`/POST `[0,1,14]` options、sort_index 表、`cus` 盐注入）、xbogus、xgorgon（App 链）、websign（`x-secsdk-web-signature = md5({uifid}_{timestamp}_{salt}_{query})`，uifid 取 `UIFID_TEMP`/`UIFID` cookie，verifyFp/fp/timestamp 追加、签名接查询串最后——发送方必须原样发送签名后的 URL 字节，不二次转义）。
- **`fingerprint`**：`BrowserFingerprintGenerator` 移植（`abogus.py` L484-579：inner/outer/screen/avail 尺寸随机 + `platform` 字段拼接的 `w|h|…|platform` 17 段格式）。
- **`ms_token`（MsTokenManager）**：
  - 真实 msToken：POST `conf.url`（mssdk.bytedance.com），body 为 `{magic, version, dataType, strData, ulr, tspFromClient}`，从响应 `Set-Cookie` 头提取 `msToken`；有效长度校验 164/184。
  - F2 conf 三级取用：远程刷新（raw.githubusercontent.com 上 `f2.douyin.msToken`，缓存 TTL 3600s，失败退避 300s）→ 上次远程副本 → **bundled 快照**（`ms_token_conf.rs` 内置六字段常量，对齐 `auth/ms_token_conf.py`）。
  - 生成的 token 按 cookie 域缓存 60s（scope key = sha256(cookies+UA)）；失败退避 300s 内直接走随机 fallback。
  - 随机 fallback：182 字符 + `"=="`（共 184）。
- **`client.rs`（DouyinApiClient）**：
  - 双通道：**gated**（`_request_json_gated` 语义：注入 `PageBridge` hook 时走页面通道——async trait，对应参考 `page_bridge`；无桥时走 websign 直连）与 **plain**（`_request_json` 语义：直接签名请求，不补门禁签名）。
  - 重试：3 次尝试，间隔 1/2/5s；空 200 body 为反爬信号 → 换签名重试；`{403, 429}` 为风控集（可重试档）；403 body 带 `ArgusSecurityPlugin` 为**确定性拒绝**（`FailedPayload(REJECTED)`，不重试）；`LoginRequired`（status_code 2483 或 status_msg 登录标记）独立错误类型；HTTP 403/429 经页面通道时不重试（Argus 拒绝是确定性的）。
  - `_normalize_paged_response` 归一化：`items`（候选键序）、`items_missing`（显式 null 与真空列表区分——防"把失败当空收藏夹"）、`has_more`、`max_cursor`（`cursor` 回退）、`status_code`、`risk_flags`、`raw`。
  - `PageBridge` hook 为 async trait port：`fetch(path, params, method, data) -> {http_status, body}`，由应用侧现有 `bridge::PageBridge`（T U.18b/U.19 的隐藏窗口实现）适配——crate 不认识 tauri/WebView。
- **`mobile.rs`**：App 设备注册（`log.snssdk.com/service/2/device_register/`，X-Gorgon POST）+ story 详情（`story_25_filter` 兜底，对齐 `core/douyin_mobile.py` 与现有 `meta.rs` App 链 L882-1105 的既有移植）。
- **`error.rs`**：`LoginRequired{status_code, status_msg, path}` / `FailedPayload{kind: rejected|bridge_error, status, detail, websign_rejected, uifid_missing}` / 传输错误——对齐参考的语义三分（登录态 / 确定性拒绝 / 暂时性失败），供应用层映射 `AdapterError`。

### 4.3 端点清单表（24 方法）

gated = 参考实现经 `_request_json_gated`（Argus 门禁端点，桥白名单 14 路径）；plain = `_request_json` 直连签名。LumiCatch 现状对照列描述应用侧现有等价物。

| # | crate 方法 | HTTP / 路径 | 关键参数 | 分页 | 响应键 | gated | LumiCatch 现状 |
|---|---|---|---|---|---|---|---|
| 1 | `get_video_detail` | GET `/aweme/v1/web/aweme/detail/` | `aweme_id` + aid 候选 6383/1128（`_DETAIL_AID_CANDIDATES`） | — | `aweme_detail` / `filter_detail.filter_reason` | gated | ✅ `meta.rs` L144-155 已双 aid 候选 + `story_25_filter` 走 App 兜底（L41）；T4 换用 crate |
| 2 | `get_user_post` | GET `/aweme/v1/web/aweme/post/` | `sec_user_id`+`max_cursor`+`count`+`locate_query=false`+`show_live_replay_strategy=1` 等 6 项附加参数 | max_cursor | `aweme_list` | gated | ⚠️ 端点已有（`list.rs` L85）但缺附加参数；T4 补齐 |
| 3 | `get_user_like` | GET `/aweme/v1/web/aweme/favorite/` | `sec_user_id`+`max_cursor`+`count`+`locate_query=false` | max_cursor | `aweme_list` | gated | ⚠️ 端点一致（含 my_likes 键入自有 sec_uid 用法）；参数表差异 T4 补齐 |
| 4 | `get_user_mix` | GET `/aweme/v1/web/mix/list/` ∪ `/aweme/v1/web/series/list/` | 两源合并（series 整形为 mix 形态去重） | mix/list 的 max_cursor；series 整份在第一页取完 | `mix_infos`/`mix_list`/`series_infos` | gated | ❌ 无（作者"合集"口径现错误地走 `aweme/collect/`，另见 #7-#10 的 collects 家族） |
| 5 | `get_user_series` | GET `/aweme/v1/web/series/list/` | `sec_user_id`+`req_from=channel_pc_web`+**`read_new_mix=true`（必需）**+`cursor` | cursor（时间戳锚点原样回传） | `series_infos` | gated | ❌ 无 |
| 6 | `get_following_page` | GET `/aweme/v1/web/user/following/list/` | `user_id`+`sec_user_id`+`offset=0`+`count`(≤20)+`source_type=1`+`gps_access=0`+`address_book_access=0`+`min_change=0` | **时间游标**：`max_time`←响应 `min_time` | `followings`/`follow_list`/`user_list` 三键归一 | plain | ❌ 形状整体错误（`following.rs` L122-127/L202/L235）——断链三 |
| 7 | `get_user_collection` | **POST** `/aweme/v1/web/aweme/listcollection/` | query：`publish_video_strategy_type=2`+`version_code=170400`+`version_name=17.4.0`；**form body：`count`/`cursor`**；Referer `user/self?showTab=favorite_collection` | form body cursor | `aweme_list` | gated | ❌ GET `aweme/collect/`（断链二，`list.rs` L93） |
| 8 | `get_user_collects` | GET `/aweme/v1/web/collects/list/` | `cursor`+`count`+`version_code=170400`/`version_name=17.4.0` | cursor | `collects_list` | gated | ❌ 无（收藏分组元数据） |
| 9 | `get_collect_aweme` | GET `/aweme/v1/web/collects/video/list/` | `collects_id`+`cursor`+`count`+版本覆盖 | cursor | `aweme_list` | gated | ❌ 无（分组成员作品） |
| 10 | `get_user_collect_mix` | GET `/aweme/v1/web/mix/listcollection/` | `cursor`+`count`+版本覆盖 | cursor | `mix_infos` | gated | ❌ 无（收藏的合集） |
| 11 | `get_user_info` | GET `/aweme/v1/web/user/profile/other/` | `sec_user_id` | — | `user` | plain | ❌ 无（他者资料；LumiCatch 昵称/身份链均误用 IM 端点） |
| 12 | `get_self_info` | GET `/aweme/v1/web/user/profile/self/` | 无 sec_uid（会话 cookie 即身份） | — | `user`（含 `sec_uid`） | plain | ❌ 无——断链一的参考答案 |
| 13 | `get_mix_detail` | GET `/aweme/v1/web/mix/detail/` | `mix_id` | — | `mix_info`/`mix_detail` | gated | ❌ 无 |
| 14 | `get_mix_aweme` | GET `/aweme/v1/web/mix/aweme/` | `mix_id`+`cursor`+`count` | cursor | `aweme_list` | gated | ✅ 端点已有（`list.rs` L96，Collection 变体=作者合集作品页）；T4 换用 crate 统一形状 |
| 15 | `get_music_detail` | GET `/aweme/v1/web/music/detail/` | `music_id` | — | `music_info` | gated | ❌ 无 |
| 16 | `get_music_aweme` | GET `/aweme/v1/web/music/aweme/` | `music_id`+`cursor`+`count` | cursor | `aweme_list` | gated | ✅ 端点已有（`list.rs` L99，MusicPage 变体，现为 ASSUMPTION 状态）；T4 一并对齐 |
| 17 | `get_live_room_info` | GET `/webcast/room/reflow/info/`（room_id 形态，`api.amemv.com`）或 `/webcast/room/web/enter/`（web_rid 形态，live 域） | `room_id`+`sec_user_id`+`type_id`+`live_id`+`app_id=1128` 或 `web_rid`+`live_id=1` 等 | — | `data.room`/`room` 多路归一 | plain | ❌ 无（live 采集不在 LumiCatch 当前范围，方法按表移植备用） |
| 18 | `get_live_replay_episode` | GET `/aweme/v1/web/show/episode/enter/` | `channel=""`+`episode_id` | — | `data.episode`/`episode_info`/`show_episode` | plain | ❌ 无 |
| 19 | `get_live_replay_info` | GET `/aweme/v1/web/show/episode/replay_list/` | `channel=""`+`episode_id`+`room_id`(可选 `replay_id`) | — | `data` 内 `replay`/`info_list`/`replay_list` 多路归一 | plain | ❌ 无 |
| 20 | `get_hot_search_board` | GET `/aweme/v1/web/hot/search/list/` | `detail_list=1`+`source=6` | — | `data.word_list`/`word_list` | plain | ❌ 无 |
| 21 | `search_aweme` | GET `/aweme/v1/web/general/search/single/` | `keyword`+`search_channel=aweme_video_web`+`sort_type`+`publish_time`+`offset`+`count` 等 | offset | `data[].aweme_info` 拍平 | plain | ❌ 无 |
| 22 | `get_aweme_comments` | GET `/aweme/v1/web/comment/list/` | `aweme_id`+`cursor`+`count`+`item_type=0` 等 | cursor | `comments` | plain | ❌ 无 |
| 23 | `get_aweme_comment_replies` | GET `/aweme/v1/web/comment/list/reply/` | `item_id`+`comment_id`+`cursor`+`count` | cursor | `comments` | plain | ❌ 无 |
| 24 | `resolve_short_url` | GET（裸跟随 302，无签名） | 任意 v.douyin.com 短链 | — | 最终 URL（≥400 视为失败） | —（不签名） | ✅ 应用侧已有等价物（短链展开链），不重复移植 |

**明确不在移植范围**（参考实现中的应用层/浏览器依赖能力，LumiCatch 由 Tauri WebView 桥或引擎等价物承担）：

- `get_user_info_via_page`（`api_client.py` L1410，`get_user_info` 的页桥降级变体：直连被空 200 打回时由登录窗口取同一份资料；参考实现有意不并入 `get_user_info`——避免每分钟监控把隐藏窗口一直开着）——归入**桥能力**而非 crate 方法：crate 的 gated/plain 双通道 + `PageBridge` hook 已表达"同一端点的通道切换"语义，"直连失败后何时降级页面通道"是应用侧路由决策，由应用层桥路由矩阵（D1–D5）承担等价能力，不单列 crate 方法。
- `save_user_homepage_screenshot` / `collect_user_post_ids_via_browser`（`api_client.py` L1914+/L2060+，Electron/Playwright 浏览器采集）——LumiCatch 的 `PageBridge`（T U.18a/U.19 隐藏窗口）与采集引擎已覆盖等价能力。
- cookie_fetcher（浏览器登录取 cookie）——LumiCatch 用 Tauri WebView 登录流（`account/login.rs`）。
- user_modes 下载策略、live 下载/ffmpeg/whisper 等 CLI 应用层——LumiCatch 引擎已有等价物（增量、判重、水印选择等，见 `meta.rs` 模块文档）。

### 4.4 Python 依赖 → Rust 映射表

目标：**新增外部依赖 crate 数 = 0**（全部复用锁内既有包）。

| Python 依赖 | 用途（参考处） | Rust 对应 | 锁内状态 |
|---|---|---|---|
| aiohttp / httpx | HTTP 客户端（`_request_json` 全家） | `reqwest`（复用现有 rustls-no-provider + ring 栈，`Cargo.toml` L134-143） | ✅ 已在锁内 |
| yarl（`URL(..., encoded=True)`） | "签名后字节原样发送" | `url` crate：签名阶段产出完整字符串，发送时**不经二次转义**——reqwest 以 `&str` URL 直接发送；解析仅用于输入侧 | ✅ 已在锁内 |
| gmssl sm3 | ABogus 内哈希 | `sm3`（~0.4） | ✅ 已在锁内 |
| hashlib md5 | websign 签名 | `md5`（~0.7） | ✅ 已在锁内 |
| python-dateutil / time | 时间戳 | `chrono`（~0.4） | ✅ 已在锁内 |
| urllib urlencode | query/form 编码 | `url::form_urlencoded`（url crate 自带 re-export；应用侧 `meta.rs` L1700、`url.rs` L49 已在用） | ✅ 已在锁内（随 url） |
| SimpleCookie | msToken 从 Set-Cookie 提取 | 手写 cookie 解析（从 `Set-Cookie` 头中切出 `msToken=` 段；应用侧 `meta.rs` 既有 `parse_cookie_header` 可平移） | ✅ 零新依赖 |
| threading.Lock | MsTokenManager 并发锁 | `tokio::sync::Mutex`（tokio 已在锁） | ✅ 已在锁内 |
| pyyaml | **仅** F2 远程 conf 刷新（`yaml.safe_load` 后取 `f2.douyin.msToken` 六字段） | **零新依赖方案**：对已知六字段固定嵌套（`f2.douyin.msToken.{url,magic,version,dataType,ulr,strData}`）写一个目的性小解析器（逐行 `key: value` 归约 + fixture 测试钉住真实 conf.yaml 样本），作为 pyyaml 该用法的独立 Rust 实现；若后续评估认为必须引入 serde_yaml 系 crate，走依赖治理选型（许可/MSRV/零锁定线影响）并在本文档记录裁决 | ✅ 零依赖（方案裁决记录于此） |
| random / string | fallback token / 指纹随机 | `rand` | ✅ 已在锁内 |
| json | 响应解析 | `serde_json`（含 `arbitrary_precision`，`Cargo.toml` L240） | ✅ 已在锁内 |

### 4.5 应用侧修复设计（T4 基线）

应用层调用点全部重指向 crate client；平台适配层（`platform/douyin/`）保留防腐层与路由：

1. **`resolve_own_sec_uid` → crate `get_self_info`**：替换 `im/user/info` 无签名裸请求为 `profile/self` 签名直连（带 `_default_query` 参数表 + a_bogus/X-Bogus + Cookie 头）。`probe.rs`（探针）与 `profile.rs`（昵称）**建议同步迁移**到 `profile/self`（探针分类口径保留"200 JSON 且非登录态"，但从此应答形状与参考一致）；至少清单首步必须切换——这是断链一的修复本体。
2. **`my_likes` → crate `get_user_like(own sec_uid)`**：端点已对齐，补参数表（`locate_query=false` 等，见 §2 参数表）后走 crate。
3. **`my_collections` → crate `get_user_collection()`**：POST `listcollection/`，form body 携带 `count`/`cursor`，query 带版本覆盖与 `publish_video_strategy_type=2`；`collects/list/`（分组）与 `collects/video/list/`（分组成员）作为后续分组口径的接入点。
4. **`following` → crate `get_following_page`**：`user_id`+`sec_user_id` 双键 + `source_type=1` + 三访问标记；时间游标分页（`min_time` → 下一页 `max_time`）；响应三键归一。应用的游标语法 `sec:<id>:<offset>` 需改为 `sec:<id>:<max_time>`（时间游标）。
5. **签名调用点重指向 crate（T4 收敛；建议 facade re-export 方案）**：应用侧 `platform/douyin/sign/mod.rs` 先改为 re-export crate 签名面的薄 facade（`pub use douyin_api::sign::…`，逐模块），随后逐文件删除应用侧内部实现；`sign/config.rs` 的 toml 加载器保留在应用侧作为**盐值供给者**，向 crate 注入盐值结构体。**选 facade 而非直接改全量调用点**的理由：(a) 应用侧 `meta.rs`/`list.rs` 等处的 `use super::sign::…` 路径全部保持稳定，diff 面最小、回归风险最低；(b) 既有 `tests/sign_golden.rs` 在 facade 下对同一 fixtures 继续跑通，即以测试证据确认收敛零漂移；(c) 渐进可验收——facade 先落一个提交，之后逐文件核实无内部依赖再删；facade 最终保留为薄别名或彻底内联由 T4 验收时裁量。
6. **桥集成**：crate 的 `PageBridge` hook（async trait）由应用现有 `bridge::PageBridge` port 适配实现（同一隐藏窗口、同一 fetch hook）；路由矩阵（D1–D5，含 `collects` 家族的 D4 边界决策）**保留在应用层**——crate 只提供 gated/plain 端点方法，不掌握会话归属/桥存活等路由事实。

### 4.6 风险表

| 风险 | 说明 | 缓解 |
|---|---|---|
| 盐值轮换 | Argus secsdk 盐（与 ABogus 盐）会轮换；轮换后直连回 403（参考 `websign.py` L9-10 明示："盐…随时可能被轮换；轮换后直连会回到 403"） | 盐值已在 `sign_config.toml` 外置（换盐改配置）；crate 保持盐值参数注入不回退 |
| msToken 真实生成的网络依赖 | mssdk POST 与 F2 conf 远程刷新都依赖外网（GitHub 可能不可达） | 参考的三级兜底全移植：远程（TTL 3600s/退避 300s）→ 上次副本 → bundled 快照；最终随机 fallback 保参数完整 |
| 桥可用性降级路径 | gated 端点在无桥/桥死时走 websign 直连；直连又被盐轮换打回 403 | D5 降级语义保留（直连 byte-identical）；403+Argus 标记为确定性拒绝不再重试 |
| serde_json arbitrary_precision 大整数口径 | 桥通道 body 归一化已用 `arbitrary_precision`（`bridge/numbers.rs` P7）；crate 解析须沿用同一口径，防 aweme_id/游标精度丢失 | crate 统一用 `arbitrary_precision` feature（已在锁）；golden 测试含大整数样本 |
| 游客态翻页 17 字节空壳 | 参考实测：游客第一页之后的游标只回 `{"status_code":0}`，与"翻到底"不可区分（`_normalize_post_page` 的 `pagination_missing`） | 自有清单为登录态不受影响；移植 `pagination_missing` 判定进 crate 归一化，供未来游客态清单使用 |
| `rate_limited` 文案语义 | 两码文案逐字节相同，结构性失败被渲染成限流；修复后语义需重新审视 | §3 整改建议列为后续项（本阶段不改文案）；修复验收时以日志中的真实错误码为准 |
| tauri workspace 构建 | app crate 变为 workspace 成员后的构建链变化 | T2 验收证据含 `pnpm tauri build` 产物校验（§4.1）；桌面/移动三 crate-type 语义不变 |
| T2→T4 双引擎并存中间态 | T2 起 crate 与应用侧 `sign/` 各持一份算法实现；T4 收敛前应用侧仍走旧副本，两副本存在漂移可能 | T2 为加法式并存（应用侧不引用 crate，行为零变化）；golden fixtures 双跑钉住两副本字节一致（crate 内测试 + 应用侧既有 `tests/sign_golden.rs` 同 fixtures）；T4 facade 收敛（§4.5 第 5 条）后删除应用侧实现——中间态有明确起止，不是长期状态 |

---

## 5. 验收证据表模板

| 任务 | 证据类型 | 证据位置 | 结论 |
|---|---|---|---|
| T2 crate 骨架 | cargo test 输出（workspace 根） | `cargo test -p lumicatch -p douyin-api` 全绿 | |
| T2 签名迁移零漂移 | golden 测试 | crate 内 `tests/`（迁移自 `tests/sign_golden.rs` + `tests/fixtures/golden/sign/*.json`）字节对齐 | |
| T2 workspace 构建不变 | 构建产物 | `pnpm tauri build` / `scripts/build.sh` 成功 + 工件 size 对比 | |
| T3 端点移植 | 单测（mock 断言请求形状） | crate 内 per-endpoint 测试：路径/方法/参数/分页/响应键与 §4.3 表逐项一致 | |
| T3 msToken 三级兜底 | 单测 + fixture | 远程成功/远程失败退避/bundled 兜底三态测试；conf 小解析器 fixture 钉真实 conf.yaml 样本 | |
| T4 断链一修复 | 集成测试（mock server） | `resolve_own_sec_uid` 改走 `profile/self`，mock 应答 `user.sec_uid` 解析成功 | |
| T4 断链二修复 | 集成测试 | `my_collections` 请求为 POST `listcollection/` + form body（`count`/`cursor`）| |
| T4 断链三修复 | 集成测试 | `following` 请求参数集齐（`user_id`/`source_type=1`/三标记）+ 时间游标翻页 + 三响应键归一 | |
| T4 表现码语义 | 集成测试 | mock 确定性 403 Argus 拒绝 → 终态错误码为确定性拒绝语义，不再进入无限退避熔断 | |
| T1 本文档 | 白盒证据引用 | 本文 §1–§3（全部 文件:行号）| |

---

*本文为 T1 白盒根因分析 + 移植设计基线。修复实施（T2–T4）后，§3 的文案语义审视与 §4.3 表中"❌/⚠️"状态应随验收证据更新。*
